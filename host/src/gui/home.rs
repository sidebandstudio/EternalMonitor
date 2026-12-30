//! Home: the desk with the PC and the iPad, and under it the one thing to do
//! now. While the PC waits, that is how to connect; once an iPad shows a
//! picture, what it does.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, vec2, Align, Color32, Frame, Layout, Margin, Painter, Pos2, Rect, RichText, Sense, Shape,
    Stroke, StrokeKind, Ui,
};
use eternal_wire::v2::control::{FEATURE_DECK, FEATURE_SCREEN_CONTROLS};
use eternal_wire::v3::Zeroizing;
use tracing::warn;

use super::connection_check::{Action, InTheWay};
use super::desk::{self, Desk, Mark, Shows};
use super::icons::{self, Icon};
use super::mac_permission::Permission;
use super::name_box::Naming;
use super::notices::INSTALLER_URL;
use super::theme::*;
use super::widgets::{self, Card, CardKind, Dot, Tone};
use super::{
    open_system_settings, open_windows_page, AnalyzerApp, ClientSnapshot, Copied, Page, Platform,
    ScreenMode, StatsSnapshot, StreamState,
};
use crate::arrangement::Failed;
use crate::control::{SharedControl, VddStatus};
use crate::fix::Problem;
use crate::i18n::{self, tr, trf, Device};
use crate::settings::KnownIpad;
use crate::transport::session::{named_iphone, ClientInfo};
use crate::vdd_settings::{Orientation, TextSize};

/// What a low window leaves for everything but the desk and the cards above
/// it. The first start's strip has the room of the links at the bottom.
const AROUND_THE_DESK: f32 = 372.0;
/// The bar at the top and the gap under it.
const BAR: f32 = 48.0;
/// The desk in a window with no room to spare.
const LEAST_DESK: f32 = 0.65;
/// Windows usually has the second screen up well before this.
const LATE: f64 = 6.0;
/// The first picture is on the iPad for this long before the one question.
const ASK_AFTER: f64 = 1.2;
/// An iPad that comes back this soon never left: it moved to the cable, or
/// its Wi-Fi dropped.
const SAME_VISIT: f64 = 5.0;
/// A cable the iPad doesn't use yet may be about to take over.
const CABLE_SETTLES: f64 = 4.0;
/// Windows' arrangement is read again this often.
const READ_DESK_EVERY: f64 = 1.0;
/// The room of an answered card closes by then, also under a still pointer.
const ROOM_KEPT: f64 = 1.5;
/// The pointer has moved on purpose.
const MOVED: f32 = 4.0;
/// An iPad's width over its height, before one says.
const IPAD_SHAPE: f32 = 4.0 / 3.0;

/// What the home page keeps between frames, in the window's own seconds.
#[derive(Default)]
pub(super) struct Home {
    /// The iPad that has shown a picture, while it is connected.
    live: Option<Live>,
    /// The user wants the code though an iPad is known.
    pub(super) another: bool,
    /// An unused cable has been in since.
    cable_since: Option<f64>,
    /// The first picture, or a second screen, has been on its way since.
    starting_since: Option<f64>,
    /// When this app last waited for that by itself.
    waited: Option<f64>,
    /// "What happened" about the second screen is open.
    explain: bool,
    /// This iPad's app can't be a graphics tablet, and the PC was one. Said
    /// while it is connected, and when that began.
    pub(super) no_tablet: Option<(u64, Option<Instant>)>,
    /// Windows refused to open the app when it starts.
    start_refused: bool,
    /// A new pairing code couldn't be made.
    code_failed: bool,
    desk_read: Option<f64>,
    /// A device wants to connect, and its user looks here.
    asked: bool,
    /// The page that made way for that.
    asked_on: Option<Page>,
    /// The box that changes this PC's name, while it is open.
    pub(super) naming: Option<Naming>,
    /// When the name was last changed there.
    pub(super) renamed: Option<f64>,
    qr: Option<(Zeroizing<String>, desk::PairingCode)>,
    room: Option<Room>,
    /// The height from the desk to the end of the row with "Disconnect", as
    /// last drawn.
    under_desk: f32,
}

/// Where a card was that a click just answered. "Disconnect" is below it, and
/// would move up under the pointer: a double-click could hit it.
struct Room {
    height: f32,
    /// None once a finger is lifted.
    pointer: Option<Pos2>,
    since: f64,
    /// It has been closing since.
    closes: Option<f64>,
}

impl Home {
    /// Keeps the height of an answered card free until the pointer has moved
    /// on. `card`: what the cards took in this pass.
    fn keep_room(&mut self, ui: &mut Ui, card: f32, answered: bool, now: f64) {
        let (pointer, clicked) =
            ui.input(|input| (input.pointer.latest_pos(), input.pointer.any_click()));
        if answered {
            // With the keyboard nothing is under the pointer.
            self.room = clicked.then_some(Room {
                height: card,
                pointer,
                since: now,
                closes: None,
            });
            ui.ctx().request_repaint();
            return;
        }
        let Some(room) = &mut self.room else {
            return;
        };
        let until = room.since + ROOM_KEPT;
        if room.closes.is_none() {
            let moved = pointer
                .zip(room.pointer)
                .is_some_and(|(at, clicked)| at.distance(clicked) > MOVED);
            room.closes = if now >= until {
                Some(until)
            } else {
                moved.then_some(now)
            };
        }
        let seconds = widgets::moving(ui.ctx(), 0.18);
        let left = match room.closes {
            None => {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f64(until - now));
                1.0
            }
            Some(since) if ((now - since) as f32) < seconds => {
                ui.ctx().request_repaint();
                let gone = (now - since) as f32 / seconds;
                1.0 - egui::emath::easing::cubic_out(gone)
            }
            Some(_) => {
                self.room = None;
                return;
            }
        };
        ui.add_space((room.height * left - card).max(0.0));
    }

    fn no_tablet(&mut self, info: &ClientInfo) -> bool {
        self.no_tablet = self.no_tablet.and_then(|(ipad, since)| {
            let since = since.unwrap_or(info.connected_at);
            (ipad == info.device_id && since == info.connected_at).then_some((ipad, Some(since)))
        });
        self.no_tablet.is_some()
    }
}

struct Live {
    ipad: u64,
    /// The connection that has shown a picture.
    connected_at: Instant,
    since: f64,
    seen: f64,
}

/// How a start gets on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pace {
    Usual,
    /// This app leaves Windows a few seconds between two changes.
    Waits,
    /// Windows takes long.
    Slow,
}

/// Where a connection stands.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Waiting,
    /// This device asked to connect without the code.
    Pairing(String),
    /// Connected, without a picture or its second screen yet; `true` once
    /// that takes long, until it is over.
    Starting(Pace, bool),
    Live,
}

/// The connected iPad.
struct Connected<'a> {
    info: &'a ClientInfo,
    /// It has shown a picture.
    picture: bool,
    /// What the chosen mode needs is there: a second screen once Windows has
    /// it, or has failed to add it.
    ready: bool,
    /// The second screen waits on purpose.
    waits: bool,
}

impl Home {
    fn stage(&mut self, ipad: Option<Connected>, asking: Option<&str>, now: f64) -> Stage {
        let Some(Connected {
            info,
            picture,
            ready,
            waits,
        }) = ipad
        else {
            self.starting_since = None;
            return match asking {
                Some(name) => Stage::Pairing(name.to_string()),
                None => Stage::Waiting,
            };
        };
        self.another = false;
        self.code_failed = false;
        self.live = self
            .live
            .take()
            .filter(|live| live.ipad == info.device_id && now - live.seen < SAME_VISIT);
        if let Some(live) = &mut self.live {
            live.seen = now;
        }
        // A change of size or mode counts its pictures afresh, but the iPad
        // is still there.
        let shown = picture
            || self
                .live
                .as_ref()
                .is_some_and(|live| live.connected_at == info.connected_at);
        if !shown || !ready {
            let since = *self.starting_since.get_or_insert(match &self.live {
                Some(_) => now,
                None => now - info.connected_at.elapsed().as_secs_f64(),
            });
            let late = now - since >= LATE;
            if waits {
                self.waited = Some(now);
                return Stage::Starting(Pace::Waits, late);
            }
            let slow = late && self.waited.is_none_or(|waited| now - waited >= LATE);
            return Stage::Starting(if slow { Pace::Slow } else { Pace::Usual }, late);
        }
        self.starting_since = None;
        self.waited = None;
        self.live
            .get_or_insert(Live {
                ipad: info.device_id,
                connected_at: info.connected_at,
                since: now,
                seen: now,
            })
            .connected_at = info.connected_at;
        Stage::Live
    }

    /// Whether the page shows the code though an iPad is known.
    pub(super) fn look_for_another(&mut self, another: bool) {
        self.another = another;
    }

    /// This iPad shows what it should, and nothing is on its way.
    pub(super) fn is_live(&self, info: &ClientInfo) -> bool {
        self.starting_since.is_none()
            && self
                .live
                .as_ref()
                .is_some_and(|live| live.connected_at == info.connected_at)
    }

    /// How long the iPad has shown a picture.
    pub(super) fn live_for(&self, now: f64) -> f64 {
        self.live.as_ref().map_or(0.0, |live| now - live.since)
    }
}

/// What the QR code says: this PC's address and, while pairing is on, a key
/// that runs out. With v3 on, what a v3 iPad pairs with too.
fn link(address: &str, shared: &SharedControl) -> Result<Zeroizing<String>, getrandom::Error> {
    let key = {
        let mut pairing = shared.pairing.lock();
        let required = pairing.required;
        required
            .then(|| pairing.qr_key(Instant::now()))
            .transpose()?
    };
    if let Some(link) = crate::transport::v3::qr_link(shared, address, key) {
        return Ok(link);
    }
    let mut link = Zeroizing::new(format!("eternaldisplay://{address}"));
    if let Some(key) = key {
        link.push_str("?t=");
        link.push_str(&crate::pairing::token_hex(&key));
    }
    Ok(link)
}

/// Earlier readers stop after the pairing fields. Keep those bytes in
/// zeroizing storage even when the link grows.
fn with_alternates(
    link: Zeroizing<String>,
    address: &str,
    cards: &[std::net::Ipv4Addr],
) -> Zeroizing<String> {
    let Ok(shown) = address.parse::<std::net::SocketAddrV4>() else {
        return link;
    };
    if !cards.contains(shown.ip()) {
        return link;
    }
    let extra = cards
        .iter()
        .filter(|ip| *ip != shown.ip() && ip.is_private())
        .take(3)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");
    if extra.is_empty() {
        return link;
    }
    let mut result = Zeroizing::new(String::with_capacity(link.len() + 5 + extra.len()));
    result.push_str(&link);
    result.push_str(if link.contains('?') { "&alt=" } else { "?alt=" });
    result.push_str(&extra);
    result
}

/// Why Mirror leaves bars, or what Fill trims, from the shapes of both
/// screens.
fn mirror_text(platform: Platform, pc: (u32, u32), ipad: (u16, u16), fills: bool) -> &'static str {
    let long = f32::from(ipad.0.max(ipad.1)).max(1.0);
    let short = f32::from(ipad.0.min(ipad.1)).max(1.0);
    let wider = pc.0.max(1) as f32 / pc.1.max(1) as f32 / (long / short);
    if fills && wider > 1.02 {
        tr("It fills the iPad, so the left and right edges are trimmed.")
    } else if fills && wider < 0.98 {
        tr("It fills the iPad, so the top and bottom edges are trimmed.")
    } else if wider > 1.02 {
        platform.says(
            tr("Your PC screen is wider than the iPad, so there are bars above and below."),
            tr("Your Mac's screen is wider than the iPad, so there are bars above and below."),
        )
    } else if wider < 0.98 {
        platform.says(
            tr("Your PC screen is taller than the iPad, so there are bars on both sides."),
            tr("Your Mac's screen is taller than the iPad, so there are bars on both sides."),
        )
    } else {
        platform.says(
            tr("The iPad shows the same picture as your PC."),
            tr("The iPad shows the same picture as your Mac."),
        )
    }
}

/// While the second screen didn't start, Windows and the Mac mirror the main
/// screen, and Linux shares nothing until it is tried again: whether the
/// device mirrors, and what the home page says about it.
pub(super) fn after_second_screen_failed(platform: Platform) -> (bool, &'static str) {
    match platform {
        Platform::Linux => (false, tr("Screen sharing stopped")),
        Platform::Windows | Platform::Mac => (true, tr("Mirroring for now")),
    }
}

/// Under Deck on the home page: what it is, or, while desktop access keeps it
/// from every device, where to allow it.
pub(super) fn deck_card_body(platform: Platform, waits: bool) -> &'static str {
    if waits {
        tr("Turn it on in Settings first")
    } else {
        platform.says(
            tr("Big buttons for your PC"),
            tr("Big buttons for your Mac"),
        )
    }
}

/// How the device is used.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Way {
    Mode(ScreenMode),
    Deck,
}

impl AnalyzerApp {
    pub(super) fn home_page(
        &mut self,
        ui: &mut Ui,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
        window: egui::Vec2,
    ) {
        if self.home_warns(snap, client) {
            widgets::note_warning(ui.ctx());
        }
        let now = ui.input(|input| input.time);
        let stage = self.stage(client, now);
        if self.welcome_page(ui, snap, client, &stage, window, now) {
            return;
        }
        // One thing at a time: these come once the first start is over.
        let first = self.welcome.is_some();
        let top = ui.cursor().top();
        if !first {
            self.notices(ui, snap);
            if !client.on_browser() {
                self.ipad_update_notice(ui, client);
                self.feedback_ask_card(ui, client);
            }
            self.camera_card(ui);
            #[cfg(any(windows, target_os = "linux"))]
            self.microphone_card(ui);
        }
        #[cfg(target_os = "linux")]
        self.linux_capture_notice(ui);
        // Without it a first start can stand still here.
        self.older_ipad_card(ui, &stage);
        if !first {
            if client.on_browser() {
                i18n::about_device(Device::Either, || self.another_card(ui, &stage));
            } else {
                self.another_card(ui, &stage);
            }
        }
        let cards = ui.cursor().top() - top;
        self.star.notice |= cards > 0.0;

        // In a low window the desk gets smaller for the cards above it and
        // what is under it, and still smaller before "Disconnect" is cut off.
        let mut scale = (ui.available_width() / (desk::CANVAS.x + 2.0))
            .min((window.y - AROUND_THE_DESK - cards) / desk::CANVAS.y)
            .clamp(0.8, 1.25);
        if stage == Stage::Live {
            let room = window.y - BAR - cards - self.home.under_desk;
            scale = scale.min(room / (desk::CANVAS.y + 2.0)).max(LEAST_DESK);
        }
        let way = self.in_the_way(snap, client);
        self.draw_desk(ui, snap, client, &stage, way.as_ref(), scale);
        let desk = ui.cursor().top();
        ui.add_space(6.0);
        let shown = widgets::appear(ui, ui.id().with(("under-desk", stage_id(&stage))), 0.24);
        ui.add_space((1.0 - shown) * 8.0);
        ui.scope(|ui| {
            ui.set_opacity(shown);
            ui.spacing_mut().item_spacing.y = 0.0;
            match &stage {
                Stage::Waiting => self.waiting(ui, snap, way.as_ref(), now),
                Stage::Pairing(name) => {
                    self.pairing(ui, name, snap.usb_service_reachable);
                    self.ipad_settings_foot(ui);
                }
                Stage::Starting(pace, late) => {
                    self.starting(ui, *pace, *late);
                    if !client.on_browser() {
                        self.ipad_settings_foot(ui);
                    }
                }
                Stage::Live => {
                    if let Some(info) = &client.info {
                        let end = self.live(ui, snap, client, info, now);
                        let under = end + 14.0 - desk;
                        if (under - self.home.under_desk).abs() > 0.5 {
                            self.home.under_desk = under;
                            ui.ctx().request_repaint();
                        }
                    }
                }
            }
        });
    }

    /// Where the connection stands now, with Windows' arrangement read again
    /// for the desk.
    fn stage(&mut self, client: &ClientSnapshot, now: f64) -> Stage {
        if self
            .home
            .desk_read
            .is_none_or(|read| now - read >= READ_DESK_EVERY)
        {
            self.home.desk_read = Some(now);
            crate::arrangement::refresh(&self.control.shared);
        }
        let only_deck = client.info.as_ref().is_some_and(ClientInfo::only_deck);
        // The device shows a sentence about it instead of this Mac's screen.
        let denied = client.permission == Some(Permission::ScreenRecording);
        let picture = only_deck
            || self.platform == Platform::Linux && self.second_screen_problem().is_some()
            || denied
            || self.tablet_mode()
            || client
                .report
                .as_ref()
                .is_some_and(|report| report.frames_complete > 0);
        let asking = self
            .control
            .shared
            .session
            .lock()
            .asking_for_code(Instant::now())
            .map(str::to_string);
        let ready = only_deck
            || denied
            || self.screen_mode() != ScreenMode::Second
            || self.second_screen_is_up()
            || self.second_screen_problem().is_some();
        let stage = self.home.stage(
            client.info.as_ref().map(|info| Connected {
                info,
                picture,
                ready,
                waits: self.screen_mode() == ScreenMode::Second
                    && crate::capture::second_screen::waits_on_purpose(&self.control.shared),
            }),
            asking.as_deref(),
            now,
        );
        if let Some(info) = client.info.as_ref().filter(|_| !client.on_browser()) {
            self.remember_ipad(info);
        }
        stage
    }

    /// At every pass, also while the window is minimised or in the tray: a
    /// device that wants to connect tells its user to look here for the code,
    /// or for the way to it ([`Self::another_card`]). Whatever page is open
    /// makes way, once for each time.
    pub(super) fn show_who_asks(&mut self) {
        let shared = &self.control.shared;
        let (session, code) = {
            let session = shared.session.lock();
            let code = session.asking_for_code(Instant::now()).is_some();
            (session.session_id(), code)
        };
        // Fix it is about the connected one, and its card may not show there.
        let during = session.filter(|_| self.page != Page::Fix);
        let beside = during.is_some_and(|session| {
            let ipads = &shared.pairing.lock().ipads;
            ipads.is_asked_beside(session, crate::ipads::now_s())
        });
        let asked = code || beside;
        let is_new = asked && !self.home.asked;
        self.home.asked = asked;
        if is_new {
            self.home.asked_on = (self.page != Page::Home).then_some(self.page);
            self.whats_new_makes_way();
            self.page = Page::Home;
            // It would hide the code, and only reads.
            self.connection_check = None;
        } else if !asked && self.home.asked_on == Some(Page::Fix) {
            // Its repair goes on, and says that the device is in.
            self.back_to_what_was_open();
        }
    }

    /// The person doesn't want that device: they go on where they were.
    pub(super) fn back_to_what_was_open(&mut self) {
        if let Some(page) = self.home.asked_on.take() {
            if self.page == Page::Home {
                self.page = page;
                self.whats_new_is_back();
            }
        }
    }

    /// The desk above a repair: small, and nothing on it can be moved.
    pub(super) fn small_desk(
        &mut self,
        ui: &mut Ui,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
    ) {
        let now = ui.input(|input| input.time);
        let stage = self.stage(client, now);
        let way = self.in_the_way(snap, client);
        self.draw_desk(ui, snap, client, &stage, way.as_ref(), desk::SMALL_DESK);
    }

    /// Something on this PC needs the user: more than a stream that is off, a
    /// network that may still be coming up, or an iPad that is locked.
    pub(super) fn home_warns(&self, snap: &StatsSnapshot, client: &ClientSnapshot) -> bool {
        self.in_the_way(snap, client).is_some_and(|way| {
            // A possible firewall issue or a missing announcement must
            // not open the window at sign-in while Windows starts up.
            match way.action {
                Action::Start | Action::Network | Action::Cable { fix: false } | Action::Scan => {
                    false
                }
                Action::Firewall(_) | Action::Security => !way.still_connects,
                _ => true,
            }
        }) || client.viewer().is_some()
            && match self.screen_mode() {
                ScreenMode::Second => self.second_screen_problem().is_some(),
                mode => self.monitor_choices(mode).gone,
            }
    }

    fn second_screen_is_up(&self) -> bool {
        let shared = &self.control.shared;
        #[cfg(target_os = "macos")]
        if self.platform == Platform::Mac {
            use crate::virtual_display::SecondScreenStatus;
            return matches!(
                *shared.mac_second_screen.lock(),
                SecondScreenStatus::Active(_)
            );
        }
        *shared.vdd_status.lock() == VddStatus::Active
    }

    pub(super) fn remember_ipad(&mut self, info: &ClientInfo) {
        let known = self.last_ipad.as_ref();
        let iphone = Some(info.is_iphone());
        let same = (info.device_id, &info.device_name, iphone);
        if known.is_some_and(|known| (known.id, &known.name, known.iphone) == same) {
            return;
        }
        if known.is_none_or(|known| known.id != info.device_id) {
            // Nothing begun for the one before is meant for this one.
            self.device = Default::default();
        }
        // The same one keeps the rest under a new name.
        let known = self
            .last_ipad
            .take()
            .filter(|known| known.id == info.device_id)
            .unwrap_or_default();
        self.last_ipad = Some(KnownIpad {
            id: info.device_id,
            name: info.device_name.clone(),
            iphone,
            ..known
        });
        self.persist_settings();
    }

    /// Whom the window's texts are about: the device in use, or the one waited
    /// for.
    pub(super) fn owners_device(&self, client: &ClientSnapshot) -> Device {
        match self.awaits_iphone(client) {
            Some(true) => Device::Iphone,
            Some(false) if self.goes_with_iphones => Device::IpadAmongOthers,
            // The first start also welcomes who has the Beta on an iPhone.
            None if self.welcome.is_some() => Device::Either,
            _ => self.some_device(),
        }
    }

    /// One nobody knows yet.
    pub(super) fn some_device(&self) -> Device {
        if self.goes_with_iphones {
            Device::Either
        } else {
            Device::Ipad
        }
    }

    /// Whether the device in use is an iPhone, or the one waited for. `None`
    /// while it can't be known.
    pub(super) fn awaits_iphone(&self, client: &ClientSnapshot) -> Option<bool> {
        if let Some(info) = client.info.as_ref().filter(|_| !client.on_browser()) {
            return Some(info.is_iphone());
        }
        let session = self.control.shared.session.lock();
        if let Some(name) = session.asking_for_code(Instant::now()) {
            return named_iphone(name);
        }
        let known = self.expected_ipad()?;
        known.iphone.or_else(|| named_iphone(&known.name))
    }

    /// The iPad this page waits for by name.
    fn expected_ipad(&self) -> Option<&KnownIpad> {
        self.last_ipad.as_ref().filter(|_| !self.home.another)
    }

    /// What this page is about, and across from it the way to the iPad's own
    /// settings, once there is an iPad.
    pub(super) fn headline(&mut self, ui: &mut Ui, text: &str, body: &str) {
        let words = |ui: &mut Ui| {
            widgets::wrapped(ui, text, title);
            ui.add_space(3.0);
            widgets::wrapped(ui, body, |text| {
                RichText::new(text).size(BODY).color(TEXT_MUTED)
            });
        };
        ui.add_space(6.0);
        if self.last_ipad.is_some() && self.welcome.is_none() {
            let width = widgets::button_width(ui, Some(Icon::Gear), self.ipad_settings_label());
            split(ui, width, words, |ui| self.ipad_settings_button(ui));
        } else {
            words(ui);
        }
        ui.add_space(13.0);
    }

    fn ipad_settings_label(&self) -> &'static str {
        tr("iPad settings")
    }

    fn ipad_settings_button(&mut self, ui: &mut Ui) {
        let label = self.ipad_settings_label();
        if widgets::button(ui, Tone::Secondary, Some(Icon::Gear), label).clicked() {
            self.page = super::Page::Device;
        }
    }

    /// The same way, at the same side, where a problem has the headline's
    /// place.
    fn ipad_settings_below(&mut self, ui: &mut Ui) {
        if self.last_ipad.is_some() {
            let row = vec2(ui.available_width(), 34.0);
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), |ui| {
                self.ipad_settings_button(ui)
            });
            ui.add_space(12.0);
        }
    }

    /// And while something is under way.
    fn ipad_settings_foot(&mut self, ui: &mut Ui) {
        if self.welcome.is_none() {
            self.foot(ui, |app, ui| {
                if app.last_ipad.is_some()
                    && widgets::quiet_link(ui, app.ipad_settings_label()).clicked()
                {
                    app.page = super::Page::Device;
                }
            });
        }
    }

    // ── The desk ────────────────────────────────────────────────────────────

    fn draw_desk(
        &mut self,
        ui: &mut Ui,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
        stage: &Stage,
        way: Option<&InTheWay>,
        scale: f32,
    ) {
        let shared = self.control.shared.clone();
        let platform = self.platform;
        let mode = self.screen_mode();
        let denied = client
            .permission
            .filter(|&p| p == Permission::ScreenRecording);
        let failed = denied.is_none()
            && mode == ScreenMode::Second
            && self.second_screen_problem().is_some();
        let extended = denied.is_none() && mode == ScreenMode::Second && !failed;
        let (mirrors, failed_status) = after_second_screen_failed(platform);
        let expected = self.expected_ipad().cloned();
        let disconnected = *stage == Stage::Waiting && self.disconnected(snap);
        let small = scale == desk::SMALL_DESK;
        // Too small a code to scan.
        let needs_code = way.is_some_and(|w| {
            matches!(
                w.action,
                Action::Scan | Action::Firewall(_) | Action::Security
            )
        });
        let outline = (expected.is_some() && !needs_code) || disconnected || small;
        let blocked = way.filter(|way| !way.still_connects);
        if *stage == Stage::Waiting && blocked.is_none() && !outline {
            self.encode_qr(snap);
        }

        let now = ui.input(|input| input.time);
        let arriving = *stage == Stage::Live && self.cable_arriving(snap, client, now);
        let only_deck = client.info.as_ref().is_some_and(ClientInfo::only_deck);
        let shows = match stage {
            Stage::Waiting if outline => Shows::Outline,
            Stage::Waiting if blocked.is_some() => Shows::Dark,
            Stage::Waiting => Shows::Code(self.home.qr.as_ref().map(|(_, code)| code)),
            Stage::Pairing(_) | Stage::Starting(..) => Shows::Dark,
            Stage::Live if only_deck => Shows::Buttons,
            Stage::Live if denied.is_some() => Shows::Dark,
            Stage::Live if mode == ScreenMode::Tablet => Shows::Drawing,
            Stage::Live if failed && !mirrors => Shows::Dark,
            Stage::Live if extended => Shows::Second {
                zoom: crate::capture::vdd_resolution_menu(&shared)
                    .map_or(1.0, |menu| 1.0 + 0.5 * (menu.zoom() - 1.0).clamp(0.0, 1.2)),
            },
            Stage::Live => Shows::Mirror,
        };
        let connected = client.info.as_ref();
        let ipad = match (stage, connected, &expected) {
            (Stage::Pairing(name), ..) if !name.is_empty() => name.clone(),
            (_, Some(info), _) => info.device_name.clone(),
            (_, _, Some(known)) => known.name.clone(),
            (Stage::Pairing(_), ..) => {
                i18n::about_device(self.some_device(), || tr("Your iPad")).to_string()
            }
            _ if blocked.is_some() || disconnected => tr("Your iPad").to_string(),
            _ => tr("Your iPad goes here").to_string(),
        };
        let id = connected
            .map(|info| info.device_id)
            .or(expected.as_ref().map(|known| known.id))
            .unwrap_or(0);
        let upright = only_deck
            || mode == ScreenMode::Second
                && self.settings_vdd_match
                && crate::capture::stands_upright(&shared);
        let shape = connected.map_or(IPAD_SHAPE, |info| {
            let (w, h) = (f32::from(info.screen_px.0), f32::from(info.screen_px.1));
            if w.min(h) > 0.0 {
                (w.max(h) / w.min(h)).clamp(1.0, 2.4)
            } else {
                IPAD_SHAPE
            }
        });

        let state = StreamState::of(snap, client);
        let monitors = if matches!(shows, Shows::Drawing | Shows::Mirror) {
            self.monitor_choices(mode)
        } else {
            Default::default()
        };
        // "Fix it" can do something about it on a PC.
        let freezing = platform != Platform::Mac && self.fix.freezes().is_some();
        let (status, status_color, status_dot) = match stage {
            Stage::Live if only_deck && client.on_usb() => {
                (tr("Connected by cable"), ACCENT, Dot::Live)
            }
            Stage::Live if only_deck => (tr("Connected over Wi-Fi"), ACCENT, Dot::Live),
            Stage::Live if denied.is_some() => (tr("Screen Recording is off"), WARNING, Dot::Idle),
            Stage::Live if failed => (failed_status, WARNING, Dot::Idle),
            Stage::Live if monitors.gone => (tr("Monitor not connected"), WARNING, Dot::Idle),
            Stage::Live if state == StreamState::Paused => (tr("Paused"), WARNING, Dot::Idle),
            Stage::Live if freezing => (tr("Picture keeps freezing"), WARNING, Dot::Idle),
            Stage::Live if client.on_browser() => (tr("Connected"), ACCENT, Dot::Live),
            Stage::Live if client.on_usb() => (tr("Connected by cable"), ACCENT, Dot::Live),
            Stage::Live if arriving => (tr("Moving to the cable"), ACCENT, Dot::Live),
            Stage::Live => (tr("Connected over Wi-Fi"), ACCENT, Dot::Live),
            Stage::Starting(..) => (tr("Starting"), ACCENT, Dot::Ready),
            Stage::Pairing(_) => (tr("Waiting for the code"), ACCENT, Dot::Ready),
            Stage::Waiting => match way {
                Some(way) => (way.status, WARNING, Dot::Idle),
                None if disconnected => (tr("Disconnected"), TEXT_MUTED, Dot::Idle),
                None if state != StreamState::Ready => (tr("Starting"), WARNING, Dot::Idle),
                None => (tr("Ready for your iPad"), ACCENT, Dot::Ready),
            },
        };
        let screens = shared.desk.screens();
        let pc = shared.computer.shown();
        let mut names = vec![pc.as_str(), &ipad];
        names.extend(monitors.choices.iter().map(|choice| choice.name.as_str()));
        names.extend(
            self.home
                .naming
                .as_ref()
                .map(|naming| naming.typing.name.as_str()),
        );
        draw_names(ui.ctx(), &names);
        let shown = desk::show(
            ui,
            &Desk {
                platform,
                screens: &screens,
                pc: &pc,
                renamed: self.just_renamed(now),
                ipad: &ipad,
                shape: if upright { 1.0 / shape } else { shape },
                shows,
                side: (!shared.desk.between()).then(|| shared.desk.side(id)),
                movable: *stage == Stage::Live && extended && !small && !only_deck,
                live: *stage == Stage::Live,
                status,
                status_color,
                status_dot,
                mark: match stage {
                    Stage::Waiting if blocked.is_some() => Some(Mark::Between),
                    Stage::Live if only_deck => None,
                    Stage::Live if failed || denied.is_some() || freezing => Some(Mark::OnIpad),
                    _ => None,
                },
                monitors: if small { &[] } else { &monitors.choices },
            },
            scale,
        );
        self.paint_arrival(ui, shown.ipad, scale, now);
        if !small {
            self.streaming_switch(ui, &shown, state, snap.stream_start_attempt);
        }
        self.tour.ipad = (*stage == Stage::Live && extended && !small).then_some(shown.ipad);
        if let Some(side) = shown.put {
            self.put_ipad(side);
            self.tour.put(now);
        }
        if let Some(monitor) = shown.picked {
            self.pick_monitor(mode, monitor, snap.pipeline_running);
        }
        if let Some(pencil) = shown.rename {
            self.open_name_box(pencil);
        }
        self.name_box(ui, shown.outer);
    }

    /// A cable went in moments ago, and the iPad still uses Wi-Fi.
    fn cable_arriving(&mut self, snap: &StatsSnapshot, client: &ClientSnapshot, now: f64) -> bool {
        if client.on_browser() || client.on_usb() || snap.usb_ipads == 0 {
            self.home.cable_since = None;
            return false;
        }
        let since = *self.home.cable_since.get_or_insert(now);
        snap.usb_service_reachable && now - since < CABLE_SETTLES
    }

    /// The code an iPad scans, encoded again only when its link changes.
    fn encode_qr(&mut self, snap: &StatsSnapshot) {
        let address = if snap.listen_addr.is_empty() {
            self.control.shared.target_addr.lock().to_string()
        } else {
            snap.listen_addr.clone()
        };
        let automatic = *self.control.shared.listen_on.lock() == crate::network::ListenOn::All;
        let mut cards = if automatic {
            crate::network::qr_addresses()
        } else {
            Vec::new()
        };
        let address = if automatic && self.platform == Platform::Windows {
            match (address.parse(), crate::firewall::latest()) {
                (Ok(shown), Some(report)) => report.pairing_address(shown, &mut cards).to_string(),
                _ => address,
            }
        } else {
            address
        };
        let url = match link(&address, &self.control.shared) {
            Ok(url) => url,
            Err(error) => {
                warn!(%error, "No key for the QR code");
                self.home.qr = None;
                return;
            }
        };
        let primary_len = url.len();
        let url = with_alternates(url, &address, &cards);
        if self
            .home
            .qr
            .as_ref()
            .is_some_and(|(shown, _)| *shown == url)
        {
            return;
        }
        self.home.qr = match desk::PairingCode::new(&url, primary_len) {
            Ok(code) => Some((url, code)),
            Err(error) => {
                warn!(%error, "Failed to encode QR code");
                None
            }
        };
    }

    // ── Waiting ─────────────────────────────────────────────────────────────

    /// The page is about an iPad the user disconnected here.
    pub(super) fn disconnected(&self, snap: &StatsSnapshot) -> bool {
        !self.home.another && self.can_connect_again(snap)
    }

    /// The cable of the iPad that was disconnected here is still in: it comes
    /// back over it once the user says so.
    fn can_connect_again(&self, snap: &StatsSnapshot) -> bool {
        let ipad = self.last_ipad.as_ref().map(|known| known.id);
        snap.usb_service_reachable && self.control.shared.cables.left_alone(ipad)
    }

    fn waiting(&mut self, ui: &mut Ui, snap: &StatsSnapshot, way: Option<&InTheWay>, now: f64) {
        let platform = self.platform;
        let blocked = way.is_some_and(|way| !way.still_connects);
        let disconnected = self.disconnected(snap);
        if let Some(way) = way {
            ui.add_space(8.0);
            let mut fix = None;
            if way.action == Action::Reopen {
                self.reopen_card(ui, way, snap);
            } else {
                problem_card(ui, &way.title, &way.body, |ui| {
                    let label = match way.action {
                        Action::Firewall(_) | Action::Cable { fix: true } => tr("Fix it"),
                        _ => return self.action_button(ui, way.action, snap),
                    };
                    if widgets::button(ui, Tone::Primary, None, label).clicked() {
                        fix = Some(way.action);
                    }
                });
            }
            // What comes up is said before the click.
            let comes = match way.action {
                Action::Firewall(_) => Some(tr(
                    "Windows asks for your permission once. You can keep using your PC.",
                )),
                _ => None,
            };
            if let Some(comes) = comes {
                ui.add_space(8.0);
                widgets::wrapped(ui, comes, faint);
            }
            match fix {
                Some(Action::Firewall(_)) => self.fix_as_announced(Problem::Reach),
                Some(_) => self.fix_a_problem(Some(Problem::Cable)),
                None => {}
            }
            ui.add_space(12.0);
            // The headline has it when it shows as well.
            if blocked || !disconnected {
                self.ipad_settings_below(ui);
            }
        }
        // A device that may not control this PC can't connect in this mode, and
        // the choice of the mode only comes with a device.
        if platform != Platform::Mac && self.tablet_mode() && !blocked {
            let mut mirror = false;
            ui.add_space(8.0);
            raised_card(ui, "waits-as-tablet", |ui| {
                let label = tr("Use Mirror");
                split(
                    ui,
                    widgets::button_width(ui, None, label),
                    |ui| {
                        widgets::wrapped(ui, tr("Graphics tablet"), strong);
                        widgets::wrapped(ui, tr("Draw here, watch your PC"), muted);
                    },
                    |ui| mirror = widgets::button(ui, Tone::Secondary, None, label).clicked(),
                );
            });
            ui.add_space(12.0);
            if mirror {
                self.set_screen_mode(ScreenMode::Mirror, snap.pipeline_running);
            }
        }
        // The page has no code for an iPad that has been here: it comes back
        // by itself, or with a click when it was disconnected here.
        if self.welcome.is_some() && !disconnected && self.expected_ipad().is_none() {
            if !blocked {
                self.first_connection(ui, snap, now);
            }
            return;
        }
        let known = self.expected_ipad();
        let expected = known.map(|known| i18n::name_in_text(&known.name));
        if disconnected && !blocked {
            let device = expected
                .as_deref()
                .filter(|name| has_own_name(name))
                .unwrap_or(tr("Your iPad"));
            let title = trf("{device} is disconnected", &[("device", device)]);
            let body = tr("It stays that way until you connect it again.");
            self.headline(ui, &title, body);
            if widgets::button(ui, Tone::Primary, None, tr("Connect again")).clicked() {
                let ipad = self.last_ipad.as_ref().map(|known| known.id);
                self.control.shared.cables.connect(ipad);
            }
        } else if !blocked {
            if way.is_none() {
                let (title, body) = match &expected {
                    Some(name) => (
                        tr("Ready when you are").to_string(),
                        match platform {
                            Platform::Windows | Platform::Linux if !has_own_name(name) => tr("Open EternalMonitor on your iPad. Tap this PC there if it doesn't connect by itself.").to_string(),
                            Platform::Mac if !has_own_name(name) => tr("Open EternalMonitor on your iPad. Tap this Mac there if it doesn't connect by itself.").to_string(),
                            Platform::Windows | Platform::Linux => trf(
                                "Open EternalMonitor on {device}. Tap this PC there if it doesn't connect by itself.",
                                &[("device", name)],
                            ),
                            Platform::Mac => trf(
                                "Open EternalMonitor on {device}. Tap this Mac there if it doesn't connect by itself.",
                                &[("device", name)],
                            ),
                        },
                    ),
                    None if self.last_ipad.is_some() => (
                        tr("Connect another iPad")
                            .to_string(),
                        tr("Pick whichever is easiest. This window waits for you.").to_string(),
                    ),
                    // An iPad that reads no pairing token can't be known by
                    // name, but one has been here.
                    None if self.feedback_ask.long_sessions > 0 => (
                        tr("Ready when you are").to_string(),
                        tr("Open EternalMonitor on your iPad. Tap this PC there if it doesn't connect by itself.").to_string(),
                    ),
                    None if self.windows_10() => (
                        tr("Use your iPad as a screen for this PC").to_string(),
                        tr("Pick whichever is easiest. This window waits for you.").to_string(),
                    ),
                    None => (
                        tr("Turn your iPad into a second screen")
                            .to_string(),
                        tr("Pick whichever is easiest. This window waits for you.").to_string(),
                    ),
                };
                self.headline(ui, &title, &body);
            }
            if expected.is_none() {
                ways_to_connect(ui, platform, &self.control.shared.computer.shown());
            }
        }
        self.foot(ui, |app, ui| {
            // The network checks follow the host platform, including mDNS on Linux.
            if platform != Platform::Mac
                && widgets::quiet_link(ui, tr("My iPad can't find this PC")).clicked()
            {
                app.fix_a_problem(Some(Problem::Reach));
            }
            if app.home.another {
                let back = match &app.last_ipad {
                    Some(known) => Some(about(
                        &known.name,
                        |device| trf("Back to {device}", device),
                        || tr("Back to your iPad"),
                    )),
                    // Forgotten since, but its cable needs no pairing.
                    None => app.can_connect_again(snap).then(|| tr("Back").to_string()),
                };
                if back.is_some_and(|back| widgets::quiet_link(ui, &back).clicked()) {
                    app.home.another = false;
                }
            } else if (disconnected || app.last_ipad.is_some())
                && !blocked
                && widgets::quiet_link(ui, tr("Connect another iPad")).clicked()
            {
                app.home.another = true;
            }
        });
    }

    /// The user was in System Settings. Whether they switched it on there
    /// can't be read before the next start, so the way back stays.
    fn reopen_card(&mut self, ui: &mut Ui, way: &InTheWay, snap: &StatsSnapshot) {
        problem_frame(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                widgets::wrapped(ui, &way.title, strong);
                widgets::wrapped(ui, &way.body, muted);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    self.action_button(ui, way.action, snap);
                    let settings = tr("Open System Settings");
                    if widgets::button(ui, Tone::Ghost, None, settings).clicked() {
                        Permission::ScreenRecording.open_settings();
                    }
                });
            });
        });
    }

    pub(super) fn windows_10(&self) -> bool {
        if self.platform != Platform::Windows {
            return false;
        }
        #[cfg(debug_assertions)]
        if std::env::var("ETERNAL_SIMULATE_PROBLEM").is_ok_and(|name| name == "windows-10") {
            return true;
        }
        crate::capture::second_screen::on_windows_10(&self.control.shared)
    }

    // ── Connecting ──────────────────────────────────────────────────────────

    fn pairing(&mut self, ui: &mut Ui, device: &str, cable_works: bool) {
        let (code, paused, older, open, private) = {
            let now = Instant::now();
            let mut pairing = self.control.shared.pairing.lock();
            let paused = pairing.code_pairing_paused(now);
            if paused.is_none() && widgets::in_front(ui) {
                pairing.code_is_shown(now);
            }
            (
                format!("{:06}", pairing.code()),
                paused,
                pairing.older_paused(now),
                pairing.code_counts(now),
                pairing.is_private(),
            )
        };
        let type_it = match device {
            "" => tr("Type this code on your iPad").to_owned(),
            name => about(
                name,
                |device| trf("Type this code on {device}", device),
                || tr("Type this code on your iPad"),
            ),
        };
        let (mut resume, mut not_mine, mut show) = (false, false, false);
        ui.vertical_centered(|ui| {
            ui.add_space(12.0);
            if let Some(left) = paused {
                widgets::wrapped(ui, tr("Too many wrong codes"), title);
                ui.add_space(6.0);
                let mut text = code_pairing_paused_text(left, cable_works);
                if private {
                    let who = tr("They came from a device on your Wi-Fi. None of them let it in.");
                    text = i18n::join(&[who, &text]);
                }
                widgets::wrapped(ui, &text, muted);
                ui.add_space(14.0);
                resume = widgets::button(ui, Tone::Primary, None, tr("Show a new code")).clicked();
            } else {
                widgets::wrapped(ui, &type_it, title);
                ui.add_space(10.0);
                if open {
                    let shown = format!("{} {}", &code[..3], &code[3..]);
                    let text = mono(&shown, 44.0).color(ACCENT).extra_letter_spacing(5.0);
                    ui.add(egui::Label::new(text).wrap_mode(egui::TextWrapMode::Extend));
                } else {
                    show = widgets::button(ui, Tone::Primary, None, tr("Show the code")).clicked();
                }
                ui.add_space(8.0);
                if let Some(left) = older {
                    widgets::wrapped(ui, &older_paused_text(left), muted);
                    ui.add_space(8.0);
                    let label = tr("Show a new code");
                    resume = widgets::button(ui, Tone::Secondary, None, label).clicked();
                } else {
                    widgets::wrapped(
                        ui,
                        tr("Only this once. It stops anyone else on your Wi-Fi from connecting."),
                        muted,
                    );
                }
            }
            ui.add_space(8.0);
            let label = tr("That's not my iPad");
            not_mine = widgets::button(ui, Tone::Ghost, None, label).clicked();
            if self.home.code_failed {
                ui.add_space(6.0);
                widgets::wrapped(ui, tr("There is no new code yet. Try again."), warning);
            }
        });
        if show {
            let mut pairing = self.control.shared.pairing.lock();
            pairing.code_is_shown(Instant::now());
        }
        if resume {
            self.home.code_failed = !self.resume_code_pairing();
        }
        if not_mine {
            // Whoever asked may have seen the code: the next one is new.
            self.home.code_failed = !self.new_pairing_code();
            if !self.home.code_failed {
                let mut session = self.control.shared.session.lock();
                session.dismiss_asking(Instant::now());
                drop(session);
                self.back_to_what_was_open();
            }
        }
    }

    fn starting(&mut self, ui: &mut Ui, pace: Pace, late: bool) {
        let mode = self.screen_mode();
        let doing = match mode {
            ScreenMode::Second => tr("Adding your second screen"),
            ScreenMode::Mirror => tr("Sending your screen"),
            ScreenMode::Tablet => tr("Getting your tablet ready"),
        };
        ui.add_space(30.0);
        let text = widgets::text_width(ui, doing, title);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.add_space(((ui.available_width() - text - 34.0) / 2.0).max(0.0));
            widgets::spinner(ui, 20.0);
            widgets::truncated(ui, doing, title);
        });
        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            let body = match (pace, mode) {
                (Pace::Waits, _) => tr(
                    "Your screens changed a moment ago. Your PC waits a few seconds before it changes them again.",
                ),
                (Pace::Slow, _) if self.platform == Platform::Linux => {
                    tr("Check for a screen sharing request on your desktop.")
                }
                (Pace::Slow, _) => self.platform.says(
                    tr("Windows is taking its time. Nothing is wrong yet, this keeps trying."),
                    tr("macOS is taking its time. Nothing is wrong yet, this keeps trying."),
                ),
                (Pace::Usual, ScreenMode::Second) => {
                    tr("Your screen may blink once. That's normal.")
                }
                (Pace::Usual, _) => tr("This takes a moment."),
            };
            widgets::wrapped(ui, body, muted);
            if late {
                ui.add_space(14.0);
                if widgets::button(ui, Tone::Secondary, None, tr("Cancel")).clicked() {
                    self.control.shared.disconnect_ipad();
                }
            }
        });
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }

    // ── Connected ───────────────────────────────────────────────────────────

    fn live(
        &mut self,
        ui: &mut Ui,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
        info: &ClientInfo,
        now: f64,
    ) -> f32 {
        if info.only_deck() {
            return self.live_deck(ui, info, snap.pipeline_running, now);
        }
        let mode = self.screen_mode();
        let monitors = self.monitor_choices(mode);
        let arrives = self
            .welcome
            .as_ref()
            .is_some_and(|welcome| welcome.is_done());
        if arrives {
            self.headline(
                ui,
                tr("You're connected"),
                tr("You can change this any time."),
            );
        } else if client.permission == Some(Permission::ScreenRecording) {
            // Nothing is shown yet, so there is nothing to say about how.
            ui.add_space(8.0);
        } else if mode == ScreenMode::Second && self.second_screen_problem().is_some() {
            self.second_screen_card(ui);
            if !client.on_browser() {
                self.ipad_settings_below(ui);
            }
        } else if monitors.gone {
            ui.add_space(8.0);
            let mut main = false;
            let title = if mode == ScreenMode::Tablet {
                tr("The monitor you draw on isn't connected")
            } else {
                tr("The monitor you chose isn't connected")
            };
            problem_card(
                ui,
                title,
                tr("Connect it again, or click another monitor above."),
                |ui| {
                    let label = tr("Use the main monitor");
                    main = widgets::button(ui, Tone::Primary, None, label).clicked();
                },
            );
            ui.add_space(12.0);
            if main {
                self.use_monitor(mode, String::new(), snap.pipeline_running);
            }
            if !client.on_browser() {
                self.ipad_settings_below(ui);
            }
        } else {
            if let Some(stops) = self
                .fix
                .freezes()
                .filter(|_| self.platform != Platform::Mac)
            {
                ui.add_space(8.0);
                let mut fix = false;
                problem_card(
                    ui,
                    tr("The picture keeps freezing"),
                    &trf(
                        "It stopped {number} times in the last minute.",
                        &[("number", &stops.to_string())],
                    ),
                    |ui| fix = widgets::button(ui, Tone::Primary, None, tr("Fix it")).clicked(),
                );
                ui.add_space(8.0);
                if fix {
                    self.fix_a_problem(Some(Problem::Picture));
                }
            }
            let name = info.device_name.as_str();
            let (title, body) = match mode {
                ScreenMode::Second => (
                    about(
                        name,
                        |device| trf("{device} is your second screen", device),
                        || tr("Your iPad is your second screen"),
                    ),
                    if self.control.shared.desk.between() {
                        tr("It's between your monitors. Drag it if it sits somewhere else on your desk.")
                    } else {
                        tr("Drag it to where it sits on your desk. Then move windows across that edge.")
                    },
                ),
                ScreenMode::Mirror => (
                    about(
                        name,
                        |device| trf("{device} shows this screen", device),
                        || tr("Your iPad shows this screen"),
                    ),
                    if client.on_browser() {
                        self.platform.says(
                            tr("Same picture as your PC"),
                            tr("Same picture as your Mac"),
                        )
                    } else {
                        mirror_text(
                            self.platform,
                            snap.capture_resolution,
                            info.screen_px,
                            self.fills(info.device_id) == Some(true),
                        )
                    },
                ),
                ScreenMode::Tablet => (
                    about(
                        name,
                        |device| trf("{device} is your drawing tablet", device),
                        || tr("Your iPad is your drawing tablet"),
                    ),
                    if client.on_browser() {
                        tr("Graphics tablet")
                    } else {
                        tr("Draw on the iPad and watch this screen.")
                    },
                ),
            };
            if self.home.no_tablet(info) {
                let body = tr("The app on this iPad can't be a graphics tablet yet.");
                self.headline(ui, &title, body);
            } else if let Some(monitor) = monitors.chosen() {
                let name = i18n::name_in_text(&monitor.name);
                let body = if mode == ScreenMode::Tablet {
                    trf(
                        "You draw on {monitor}. To draw on another monitor, click it above.",
                        &[("monitor", &name)],
                    )
                } else {
                    let hint = trf(
                        "Mirroring {monitor}. Click another monitor above to switch.",
                        &[("monitor", &name)],
                    );
                    i18n::join(&[&hint, body])
                };
                self.headline(ui, &title, &body);
            } else {
                self.headline(ui, &title, body);
            }
        }
        if let Some(permission) = client.permission.filter(|_| !arrives) {
            let way = permission.in_the_way(self.sent_for_screen_recording);
            if way.action == Action::Reopen {
                self.reopen_card(ui, &way, snap);
            } else {
                problem_card(ui, &way.title, &way.body, |ui| {
                    self.action_button(ui, way.action, snap)
                });
            }
            ui.add_space(12.0);
            // Without a picture it stands where the headline would.
            if permission == Permission::ScreenRecording && !client.on_browser() {
                self.ipad_settings_below(ui);
            }
        }
        self.mode_cards(ui, mode, snap.pipeline_running);
        ui.add_space(12.0);
        if arrives {
            return ui.cursor().top();
        }

        if client.on_browser() {
            self.beside_disconnect(ui, |_, ui| {
                widgets::wrapped(ui, tr("Browser"), muted);
            });
            return ui.cursor().top();
        }

        let top = ui.cursor().top();
        let mut answered = self.tour_offer(ui, client, now);
        // One thing at a time.
        let later = self.tour_comes_first();
        answered |= self.ask_about_start(ui, later, now);
        let card = ui.cursor().top() - top;
        self.home.keep_room(ui, card, answered, now);
        let silent = silence(snap, self.stream_audio(mode)).is_some();
        self.beside_disconnect(ui, |app, ui| app.picture_and_sound(ui, mode, info, silent));
        let end = ui.cursor().top();
        self.live_foot(ui, snap, client, mode, now);
        end
    }

    /// The device shows its buttons and no picture.
    fn live_deck(&mut self, ui: &mut Ui, info: &ClientInfo, running: bool, now: f64) -> f32 {
        self.headline(
            ui,
            &about(
                &info.device_name,
                |device| trf("{device} has your buttons", device),
                || tr("Your iPad has your buttons"),
            ),
            tr("Press them there. Here you choose what each one does."),
        );
        if self.control.shared.deck.fills_the_device().is_some() {
            self.mode_cards(ui, self.screen_mode(), running);
            ui.add_space(12.0);
        }
        // The tour that is still to come needs a screen, and waits for one.
        let later = self.welcome.is_some() || self.tour_is_on();
        let top = ui.cursor().top();
        let answered = self.ask_about_start(ui, later, now);
        let card = ui.cursor().top() - top;
        self.home.keep_room(ui, card, answered, now);
        self.beside_disconnect(ui, |app, ui| {
            let change = tr("Change the buttons");
            if widgets::button(ui, Tone::Primary, Some(Icon::Grid), change).clicked() {
                app.page = Page::Buttons;
            }
        });
        ui.cursor().top()
    }

    /// How the device is used. One that can be told to show nothing but its
    /// buttons has that as one more choice.
    fn mode_cards(&mut self, ui: &mut Ui, mode: ScreenMode, running: bool) {
        let second = if self.windows_10() {
            tr("Works on some Windows 10 PCs")
        } else {
            tr("More room for your windows")
        };
        let full = self.control.shared.deck.fills_the_device();
        // Linux tells no device of Deck before desktop access allows it: its
        // card opens Settings, which says what to turn on, and is never lit.
        #[cfg(target_os = "linux")]
        let waits = full.is_none() && self.linux_deck_waits_for_access();
        #[cfg(not(target_os = "linux"))]
        let waits = false;
        let now = match full {
            Some(true) => Way::Deck,
            _ => Way::Mode(mode),
        };
        let card = |way: Way, title, body| {
            let kind = CardKind::Choice(now == way);
            (way, Card { kind, title, body })
        };
        let second = card(Way::Mode(ScreenMode::Second), tr("Second screen"), second);
        let mirror = card(
            Way::Mode(ScreenMode::Mirror),
            tr("Mirror"),
            self.platform.says(
                tr("Same picture as your PC"),
                tr("Same picture as your Mac"),
            ),
        );
        let tablet = card(
            Way::Mode(ScreenMode::Tablet),
            tr("Graphics tablet"),
            tr("Draw here, watch your PC"),
        );
        let deck = card(Way::Deck, tr("Deck"), deck_card_body(self.platform, waits));
        fn row<const N: usize>(ui: &mut Ui, cards: [(Way, Card<'_>); N]) -> Option<Way> {
            let ways = cards.each_ref().map(|(way, _)| *way);
            let cards = cards.map(|(_, card)| card);
            let responses = widgets::card_row(
                ui,
                [1.0; N],
                30.0,
                cards,
                |painter, n, at, color| match ways[n] {
                    Way::Mode(mode) => paint_mode(painter, mode, at, color),
                    Way::Deck => paint_deck(painter, at, color),
                },
            );
            let clicked = responses.iter().position(|response| response.clicked());
            clicked.map(|n| ways[n])
        }
        // The Mac host has no graphics tablet mode yet.
        let chosen = match (self.platform, full.is_some() || waits) {
            (Platform::Windows | Platform::Linux, true) => row(ui, [second, mirror, tablet, deck]),
            (Platform::Windows | Platform::Linux, false) => row(ui, [second, mirror, tablet]),
            (Platform::Mac, true) => row(ui, [second, mirror, deck]),
            (Platform::Mac, false) => row(ui, [second, mirror]),
        };
        if let Some(chosen) = chosen {
            self.choose_way(chosen, running);
        }
    }

    /// One of those cards was clicked.
    pub(super) fn choose_way(&mut self, chosen: Way, running: bool) {
        // Desktop access, in Settings, says what the choice needs.
        #[cfg(target_os = "linux")]
        {
            let blocked = self.linux_blocks(chosen);
            self.linux_blocked = blocked.then_some(chosen);
            if blocked {
                self.page = Page::Settings;
                return;
            }
        }
        match chosen {
            Way::Mode(chosen) => {
                self.home.explain = false;
                // First: the stream may start anew for the other mode.
                self.control.shared.deck.fill_the_device(false);
                self.set_screen_mode(chosen, running);
            }
            Way::Deck => self.control.shared.deck.fill_the_device(true),
        }
    }

    /// The same card in the tray was clicked.
    #[cfg(any(windows, target_os = "linux", feature = "test-hooks"))]
    pub fn choose_in_tray(&mut self, mode: ScreenMode) {
        let running = crate::stats::PIPELINE_STATS.lock().pipeline_running;
        self.choose_way(Way::Mode(mode), running);
    }

    /// The card that is lit in the tray: none while the device shows only its
    /// buttons.
    #[cfg(any(windows, target_os = "linux", feature = "test-hooks"))]
    pub fn chosen_in_tray(&self) -> Option<ScreenMode> {
        let buttons = self.control.shared.deck.fills_the_device() == Some(true);
        (!buttons).then(|| self.screen_mode())
    }

    /// What the device can do, on as many rows as that needs in this language,
    /// and Disconnect across from it, always at the same place.
    fn beside_disconnect(&mut self, ui: &mut Ui, controls: impl FnOnce(&mut Self, &mut Ui)) {
        let disconnect = tr("Disconnect");
        let width = widgets::button_width(ui, None, disconnect);
        let mut leave = false;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let room = ui.available_width() - width - 14.0;
            ui.allocate_ui_with_layout(vec2(room, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(room);
                controls(self, ui);
            });
            leave = widgets::button(ui, Tone::Danger, None, disconnect).clicked();
        });
        if leave {
            self.control.shared.disconnect_ipad();
        }
    }

    /// After sound that stopped working.
    pub(super) fn sound_again(&self, ui: &mut Ui) {
        if widgets::quiet_link(ui, tr("Try again")).clicked() {
            self.control
                .shared
                .audio_again
                .store(true, Ordering::SeqCst);
        }
    }

    /// The PC's sound is meant for the iPad.
    fn stream_audio(&self, mode: ScreenMode) -> bool {
        mode != ScreenMode::Tablet && self.control.shared.audio_enabled.load(Ordering::SeqCst)
    }

    fn picture_and_sound(
        &mut self,
        ui: &mut Ui,
        mode: ScreenMode,
        info: &ClientInfo,
        silent: bool,
    ) {
        let shared = self.control.shared.clone();
        let sound = shared.audio_enabled.load(Ordering::SeqCst);
        let upright = crate::capture::stands_upright(&shared);
        // Both belong to a second screen in the iPad's own shape.
        let shapes = self.second_screen_shapes();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
            let (icon, label) = match (sound, silent) {
                (true, true) => (Icon::Warning, tr("No sound on iPad")),
                (true, false) => (Icon::Speaker, tr("Sound on iPad")),
                (false, _) => (
                    Icon::Speaker,
                    self.platform.says(tr("Sound on PC"), tr("Sound on Mac")),
                ),
            };
            let tablet = mode == ScreenMode::Tablet;
            // The Mac host's second screen always lies on its side.
            let mac = self.platform == Platform::Mac;
            if !tablet && widgets::button(ui, Tone::Secondary, Some(icon), label).clicked() {
                self.set_stream_audio(!sound);
            }
            if !tablet && sound && !silent && shared.sound_can_move(mac) {
                let label = self
                    .platform
                    .says(tr("Play on the PC too"), tr("Play on the Mac too"));
                let too = shared.computer_plays_too.load(Ordering::SeqCst);
                if let Some(too) = switch_in_row(ui, label, too) {
                    self.set_computer_plays_too(too);
                }
            }
            if info.feature_caps & FEATURE_DECK != 0
                && widgets::button(ui, Tone::Secondary, Some(Icon::Grid), tr("Buttons")).clicked()
            {
                self.page = Page::Buttons;
            }
            if mode == ScreenMode::Mirror {
                self.fill_button(ui, info);
            }
            if tablet && info.takes_pencil() && self.pen_enabled() {
                self.pen_ring_switch(ui);
            }
            if mode != ScreenMode::Second {
                return;
            }
            let label = if upright {
                tr("Turn sideways")
            } else {
                tr("Turn upright")
            };
            if !mac
                && widgets::button_ex(ui, Tone::Secondary, Some(Icon::Turn), label, shapes, 0.0)
                    .clicked()
            {
                self.set_vdd_orientation(if upright {
                    Orientation::Landscape
                } else {
                    Orientation::Portrait
                });
            }
            let menu = shapes
                .then(|| crate::capture::vdd_resolution_menu(&shared))
                .flatten();
            if let Some(menu) = menu.filter(|menu| menu.text_sizes().is_some()) {
                let label = tr("Text size");
                let chosen = menu.text.map(|text| text as usize);
                let names = [tr("More room"), tr("Normal"), tr("Bigger text")];
                let show = |ui: &mut Ui| {
                    let response = ui.label(RichText::new(label).size(13.0).color(TEXT_MUTED));
                    widgets::automation_id(&response, label);
                    widgets::letter_sizes(ui, chosen, names).map(|at| TextSize::ALL[at])
                };
                let wide = widgets::LETTER_SIZES;
                let picked = if width_beside(ui, label, wide) <= ui.available_size_before_wrap().x {
                    show(ui)
                } else {
                    beside(ui, label, wide, show)
                };
                if let Some(picked) = picked {
                    crate::capture::pick_text_size(&shared, picked);
                }
            }
        });
    }

    /// Windows' own dot is hard to find on a large monitor.
    fn pen_ring_switch(&mut self, ui: &mut Ui) {
        let label = tr("Show a ring where the Pencil is");
        let on = self.control.shared.mark_pen.load(Ordering::SeqCst);
        if let Some(on) = switch_in_row(ui, label, on) {
            self.set_mark_pen(on);
        }
    }

    /// Mirror on a screen of another shape: bars, or the edges cut off. An
    /// older iPad app has the choice in its own settings.
    fn fill_button(&mut self, ui: &mut Ui, info: &ClientInfo) {
        if info.feature_caps & FEATURE_SCREEN_CONTROLS == 0 {
            return;
        }
        let fills = self.fills(info.device_id) == Some(true);
        let label = if fills {
            tr("Show everything")
        } else {
            tr("Fill the iPad")
        };
        if widgets::button(ui, Tone::Secondary, Some(Icon::Fit), label).clicked() {
            self.set_fills(info.device_id, !fills);
        }
    }

    /// One line about what could be better, when something could.
    fn live_foot(
        &mut self,
        ui: &mut Ui,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
        mode: ScreenMode,
        now: f64,
    ) {
        // Reads when the cable went in, whatever is said below.
        let arriving = self.cable_arriving(snap, client, now);
        let unused = self.home.cable_since.is_some() && !arriving;
        let failed = self.control.shared.desk.failed();
        if let Some(failed) = failed.filter(|_| mode == ScreenMode::Second) {
            self.foot(ui, |app, ui| {
                let platform = app.platform;
                foot_text(
                    ui,
                    match failed {
                        Failed::Move if platform == Platform::Linux => {
                            tr("The desktop couldn't move the second screen.")
                        }
                        Failed::Size if platform == Platform::Linux => {
                            tr("The desktop couldn't apply that resolution.")
                        }
                        Failed::Move => platform.says(
                            tr("Windows didn't move the screen, so it stays where it was."),
                            tr("macOS didn't move the screen, so it stays where it was."),
                        ),
                        // A Mac's second screen comes back at another size.
                        Failed::Size => {
                            tr("Windows didn't change the screen, so it stays as it was.")
                        }
                    },
                );
                let link = if platform == Platform::Windows {
                    tr("Arrange it in Windows")
                } else {
                    tr("Arrange it in System Settings")
                };
                if widgets::quiet_link(ui, link).clicked() {
                    match app.platform {
                        Platform::Windows => open_windows_page("ms-settings:display"),
                        Platform::Linux => {
                            #[cfg(target_os = "linux")]
                            super::linux::open_settings("display");
                        }
                        Platform::Mac => {
                            open_system_settings("com.apple.Displays-Settings.extension")
                        }
                    }
                }
            });
        } else if let Some(why) = silence(snap, self.stream_audio(mode)) {
            self.foot(ui, |app, ui| {
                foot_dot(ui, WARNING);
                foot_text(ui, why);
                if snap.audio.error.is_some() {
                    app.sound_again(ui);
                }
            });
        } else if unused {
            self.foot(ui, |app, ui| {
                foot_dot(ui, WARNING);
                foot_text(
                    ui,
                    tr("The cable is plugged in, but you're still on Wi-Fi."),
                );
                if app.platform == Platform::Mac {
                    // The device decides: its app offers the cable.
                } else if widgets::quiet_link(ui, tr("Use the cable")).clicked() {
                    app.check_connection(snap);
                }
            });
        } else if mode == ScreenMode::Second && self.windows_10() {
            self.foot(ui, |app, ui| {
                foot_text(
                    ui,
                    tr("Second screen is made for Windows 11 and works on some Windows 10 PCs."),
                );
                if widgets::quiet_link(ui, tr("Write to us, we'll help")).clicked() {
                    app.open_feedback();
                }
            });
        } else if room_at_the_foot(ui) >= 14.0 {
            // Only the star, which is in Help as well: nobody scrolls for it.
            self.foot(ui, |_, _| {});
        }
    }

    /// Once, a moment after the device is there, unless something else comes
    /// first. Whether it was answered in this pass.
    fn ask_about_start(&mut self, ui: &mut Ui, later: bool, now: f64) -> bool {
        if self.ask_start_on_boot && self.settings_start_on_boot {
            // Already on: nothing to ask.
            self.answer_start_on_boot(false);
        }
        // The Mac host can't open by itself yet.
        if later || !self.ask_start_on_boot || self.platform == Platform::Mac {
            return false;
        }
        let wait = ASK_AFTER - self.home.live_for(now);
        if wait > 0.0 {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(wait.max(0.05)));
            return false;
        }
        let answered = self.start_on_boot_question(ui);
        ui.add_space(12.0);
        answered
    }

    /// Whether it was answered in this pass.
    fn start_on_boot_question(&mut self, ui: &mut Ui) -> bool {
        let mut answer = None;
        let refused = self.home.start_refused;
        raised_card(ui, "start-on-boot", |ui| {
            let yes = tr("Yes");
            let not_now = tr("Not now");
            let buttons = widgets::button_width(ui, None, yes)
                + widgets::button_width(ui, None, not_now)
                + 7.0;
            split(
                ui,
                buttons,
                |ui| {
                    let question = if self.platform == Platform::Linux {
                        tr("Open EternalMonitor when you sign in?")
                    } else {
                        tr("Open EternalMonitor when Windows starts?")
                    };
                    widgets::wrapped(ui, question, strong);
                    if refused {
                        let why = if self.platform == Platform::Linux {
                            tr("Couldn't save the login entry. Try again here or in Settings.")
                        } else {
                            tr(
                            "Windows didn't allow it. You can try again now, or later in Settings.",
                        )
                        };
                        widgets::wrapped(ui, why, warning);
                    } else {
                        let then =
                            tr("Then this PC is ready whenever you open the app on your iPad.");
                        widgets::wrapped(ui, then, muted);
                    }
                },
                |ui| {
                    if widgets::button(ui, Tone::Primary, None, yes).clicked() {
                        answer = Some(true);
                    }
                    if widgets::button(ui, Tone::Ghost, None, not_now).clicked() {
                        answer = Some(false);
                    }
                },
            );
        });
        if let Some(yes) = answer {
            self.answer_start_on_boot(yes);
        }
        answer.is_some()
    }

    /// The question stays while Windows refuses.
    fn answer_start_on_boot(&mut self, yes: bool) {
        self.home.start_refused = yes && !self.set_start_on_boot(true);
        if !self.home.start_refused {
            self.ask_start_on_boot = false;
            self.persist_settings();
        }
    }

    /// The second screen isn't there, so the iPad mirrors: one way to try
    /// again, and what happened for whoever wants it, or needs it.
    fn second_screen_card(&mut self, ui: &mut Ui) {
        let Some(notice) = self.second_screen_problem() else {
            return;
        };
        let failure = crate::capture::second_screen::notice_failure(&self.control.shared);
        let explained = self.home.explain || notice.must_read(failure);
        #[cfg(target_os = "linux")]
        let choose_virtual = notice.body == crate::capture::linux::CHOOSE_KDE_VIRTUAL;
        #[cfg(not(target_os = "linux"))]
        let choose_virtual = false;
        // One that turns the PC's own screen off is only started again by
        // whoever has read that.
        let warned = matches!(failure, Some("panel_lost" | "panel_lost_before"));
        let (mut fix, mut retry, mut explain) = (false, false, false);
        ui.add_space(8.0);
        problem_card(
            ui,
            tr("The second screen didn't start"),
            if choose_virtual {
                tr("If KDE asks which screen to share, choose New Virtual Output. Approve the sharing request.")
            } else if self.platform == Platform::Linux {
                tr("Your iPad shows no picture until you try again.")
            } else {
                tr("Your iPad shows your main screen until this is fixed.")
            },
            |ui| {
                // A Mac has no "Fix it".
                if warned || self.platform != Platform::Windows && notice.retry {
                    retry = widgets::button(ui, Tone::Primary, None, tr("Try again")).clicked();
                } else if notice.retry || notice.installer {
                    fix = widgets::button(ui, Tone::Primary, None, tr("Fix it")).clicked();
                }
                if !explained {
                    explain = widgets::button(ui, Tone::Ghost, None, tr("What happened")).clicked();
                }
            },
        );
        if explained {
            let shown = widgets::appear(ui, ui.id().with("what-happened"), 0.24);
            let mut copy_logs = false;
            ui.scope(|ui| {
                ui.set_opacity(shown);
                ui.add_space(8.0);
                let body = if choose_virtual {
                    tr("Your iPad shows no picture until you try again.")
                } else {
                    &notice.body
                };
                widgets::wrapped(ui, body, muted);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 18.0;
                    if notice.installer {
                        widgets::link(ui, tr("Download installer"), INSTALLER_URL);
                    }
                    copy_logs = widgets::quiet_link(ui, tr("Copy logs")).clicked();
                });
            });
            if let Some(text) = copy_logs
                .then(|| crate::logging::copied_log_text(&self.control.shared))
                .flatten()
            {
                self.copy(ui.ctx(), Copied::Logs, text);
            }
        }
        ui.add_space(12.0);
        self.home.explain |= explain;
        if retry {
            self.home.explain = false;
            #[cfg(target_os = "macos")]
            if self.platform == Platform::Mac {
                // The main screen's picture goes on meanwhile.
                crate::capture::try_second_screen_again(&self.control.shared);
                return;
            }
            self.restart_stream();
        }
        if fix {
            self.home.explain = false;
            self.fix_a_problem(Some(Problem::SecondScreen));
        }
    }

    /// Small print at the bottom of the window, or under the rest when there
    /// is no room to spare, with the star at its end.
    fn foot(&mut self, ui: &mut Ui, add: impl FnOnce(&mut Self, &mut Ui)) {
        ui.add_space(room_at_the_foot(ui).max(14.0));
        ui.spacing_mut().interact_size.y = 22.0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(18.0, 4.0);
            add(self, ui);
            if self.welcome.is_none() {
                self.star_button(ui);
            }
        });
    }
}

fn stage_id(stage: &Stage) -> u8 {
    match stage {
        Stage::Waiting => 0,
        Stage::Pairing(_) => 1,
        Stage::Starting(..) => 2,
        Stage::Live => 3,
    }
}

/// A switch and what it does, beside a row's buttons and as tall as they are.
/// Returns what it was switched to.
fn switch_in_row(ui: &mut Ui, label: &'static str, mut on: bool) -> Option<bool> {
    beside(ui, label, widgets::SWITCH.x, |ui| {
        let name = i18n::automation(label).map_or(label.to_string(), |names| names.name);
        let switch = widgets::toggle(ui, &mut on, &name);
        let text = ui.add(
            egui::Label::new(RichText::new(label).size(13.0).color(TEXT_MUTED))
                // The keyboard has the switch.
                .sense(Sense::CLICK),
        );
        widgets::automation_id(&text, label);
        if text.clicked() {
            on = !on;
        }
        (switch.changed() || text.clicked()).then_some(on)
    })
}

fn width_beside(ui: &Ui, label: &str, wide: f32) -> f32 {
    let font = egui::FontId::proportional(13.0);
    let words = ui.painter().layout_no_wrap(label.into(), font, TEXT_MUTED);
    words.size().x.ceil() + ui.spacing().item_spacing.x + wide
}

/// Shows `label` and what is `wide` beside it as one piece, which a full row
/// passes on to the next.
fn beside<T>(ui: &mut Ui, label: &str, wide: f32, show: impl FnOnce(&mut Ui) -> T) -> T {
    let width = width_beside(ui, label, wide);
    let size = vec2(width.min(ui.max_rect().width()), 34.0);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_height(34.0);
        show(ui)
    })
    .inner
}

/// Why the code there is doesn't let an older iPad app in.
pub(super) fn older_paused_text(left: Duration) -> String {
    trf(
        "Too many wrong codes. Older app versions can try again in {minutes} min.",
        &[("minutes", &minutes_left(left))],
    )
}

fn minutes_left(left: Duration) -> String {
    left.as_secs().div_ceil(60).max(1).to_string()
}

/// Why no code is shown, for how long, and what still works.
pub(super) fn code_pairing_paused_text(left: Duration, cable_works: bool) -> String {
    let minutes = minutes_left(left);
    let minutes = [("minutes", minutes.as_str())];
    if cable_works {
        trf(
            "No code works for the next {minutes} min. The QR code and a cable still do.",
            &minutes,
        )
    } else {
        trf(
            "No code works for the next {minutes} min. The QR code still does.",
            &minutes,
        )
    }
}

/// iPadOS tells apps every iPad's name is "iPad", unless Apple allows more.
/// iOS does the same with "iPhone".
pub(super) fn has_own_name(device: &str) -> bool {
    !matches!(device.trim(), "iPad" | "iPhone")
}

/// A sentence with the device's own name in it, or `unnamed` without one.
pub(super) fn about(
    device: &str,
    named: impl FnOnce(&[(&str, &str)]) -> String,
    unnamed: impl FnOnce() -> &'static str,
) -> String {
    if has_own_name(device) {
        named(&[("device", &i18n::name_in_text(device))])
    } else {
        about_this(device, unnamed).to_string()
    }
}

/// `text` about the device of this name. One that says no kind is taken for
/// the one the window is about.
pub(super) fn about_this<T>(device: &str, text: impl FnOnce() -> T) -> T {
    match named_iphone(device) {
        Some(iphone) => i18n::about_device(Device::of(iphone), text),
        None => text(),
    }
}

/// Why the iPad plays no sound though it should (`wanted`), if something
/// keeps it from that.
fn silence(snap: &StatsSnapshot, wanted: bool) -> Option<&'static str> {
    if !wanted {
        None
    } else if snap.audio.status == crate::audio::DEVICE_IN_USE_STATUS {
        Some(tr(
            "Another app is using your speakers. The sound comes back when it lets go.",
        ))
    } else if snap.audio.error.is_some() {
        Some(tr("The sound stopped working."))
    } else {
        None
    }
}

fn warning(text: String) -> RichText {
    RichText::new(text).size(SMALL).color(WARNING)
}

pub(super) fn title(text: String) -> RichText {
    RichText::new(text)
        .family(semibold())
        .size(21.0)
        .color(TEXT)
}

fn ways_to_connect(ui: &mut Ui, platform: Platform, name: &str) {
    let name = i18n::name_in_text(name);
    let open = match platform {
        Platform::Windows | Platform::Linux => trf("Tap {pc} on your iPad.", &[("pc", &name)]),
        Platform::Mac => trf("Tap {mac} on your iPhone or iPad.", &[("mac", &name)]),
    };
    let icons = [Icon::Scan, Icon::Tablet, Icon::Plug];
    let card = |first, title, body| Card {
        kind: CardKind::Note(first),
        title,
        body,
    };
    widgets::card_row(
        ui,
        [1.25, 1.0, 1.0],
        20.0,
        [
            card(
                true,
                tr("Scan the code"),
                tr("Open EternalMonitor on your iPad and tap Scan the code."),
            ),
            card(
                false,
                platform.says(tr("Tap this PC"), tr("Tap this Mac")),
                &open,
            ),
            card(false, tr("Plug in a cable"), tr("No Wi-Fi or code needed.")),
        ],
        |painter, n, at, color| {
            icons::paint(
                painter,
                Rect::from_min_size(at, vec2(20.0, 20.0)),
                icons[n],
                color,
            )
        },
    );
}

/// The PC and the iPad, with nothing on them.
fn paint_screens(painter: &Painter, at: Pos2, color: Color32) {
    let p = |x: f32, y: f32| at + vec2(x, y);
    let stroke = Stroke::new(1.6, color);
    for (corner, size) in [
        (p(1.0, 1.0), vec2(34.0, 22.0)),
        (p(41.0, 7.0), vec2(20.0, 16.0)),
    ] {
        let screen = Rect::from_min_size(corner, size);
        painter.rect_stroke(screen, 3.0, stroke, StrokeKind::Middle);
    }
    painter.line_segment([p(18.0, 23.0), p(18.0, 28.0)], stroke);
    painter.line_segment([p(12.0, 28.5), p(24.0, 28.5)], stroke);
}

/// The PC and the iPad in one mode, 62 by 30.
fn paint_mode(painter: &Painter, mode: ScreenMode, at: Pos2, color: Color32) {
    paint_screens(painter, at, color);
    let p = |x: f32, y: f32| at + vec2(x, y);
    let r = |x, y, w, h| Rect::from_min_size(p(x, y), vec2(w, h));
    let stroke = Stroke::new(1.6, color);
    let line = |points: &[(f32, f32)]| {
        painter.add(Shape::line(
            points.iter().map(|&(x, y)| p(x, y)).collect(),
            stroke,
        ));
    };
    match mode {
        ScreenMode::Second => {
            painter.rect_filled(r(6.0, 6.0, 14.0, 10.0), 1.5, color);
            painter.rect_filled(r(46.0, 11.0, 10.0, 8.0), 1.5, color.gamma_multiply(0.55));
        }
        ScreenMode::Mirror => {
            painter.rect_filled(r(6.0, 6.0, 14.0, 10.0), 1.5, color);
            painter.rect_filled(r(44.5, 10.0, 8.0, 6.5), 1.0, color);
        }
        ScreenMode::Tablet => {
            line(&[
                (7.0, 16.0),
                (9.0, 12.2),
                (11.0, 11.0),
                (13.5, 13.2),
                (16.0, 13.4),
                (18.0, 11.0),
                (20.0, 9.4),
                (22.5, 11.0),
                (25.0, 11.0),
                (28.0, 9.0),
            ]);
            line(&[
                (47.0, 19.0),
                (48.0, 16.0),
                (55.0, 9.0),
                (57.0, 11.0),
                (50.0, 18.0),
                (47.0, 19.0),
            ]);
        }
    }
}

/// The PC, and the buttons on the iPad, 62 by 30.
fn paint_deck(painter: &Painter, at: Pos2, color: Color32) {
    paint_screens(painter, at, color);
    for n in 0..6 {
        let key = vec2(44.0 + (n % 3) as f32 * 5.0, 10.5 + (n / 3) as f32 * 5.0);
        let faint = if n == 1 { 1.0 } else { 0.55 };
        painter.rect_filled(
            Rect::from_min_size(at + key, vec2(4.0, 4.0)),
            1.0,
            color.gamma_multiply(faint),
        );
    }
}

/// `text` on the left and `controls`, `width` wide, at the right, level with
/// its middle.
pub(super) fn split(
    ui: &mut Ui,
    width: f32,
    text: impl FnOnce(&mut Ui),
    controls: impl FnOnce(&mut Ui),
) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        let room = (ui.available_width() - width - 14.0).max(140.0);
        let text =
            ui.allocate_ui_with_layout(vec2(room, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(room);
                ui.spacing_mut().item_spacing.y = 2.0;
                text(ui);
            });
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), text.response.rect.height()),
            Layout::right_to_left(Align::Center),
            controls,
        );
    });
}

pub(super) fn raised_card(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    let shown = widgets::appear(ui, ui.id().with(id), 0.24);
    ui.add_space((1.0 - shown) * 8.0);
    ui.scope(|ui| {
        ui.set_opacity(shown);
        Frame::new()
            .fill(SURFACE_RAISED)
            .stroke(Stroke::new(1.0, BORDER_STRONG))
            .corner_radius(12.0)
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                add(ui);
            });
    });
}

/// What is wrong, what it means and the one button, in amber.
pub(super) fn problem_card(ui: &mut Ui, title: &str, body: &str, action: impl FnOnce(&mut Ui)) {
    problem_frame(ui, |ui| {
        split(
            ui,
            210.0,
            |ui| {
                widgets::wrapped(ui, title, strong);
                widgets::wrapped(ui, body, muted);
            },
            action,
        );
    });
}

/// Amber, with the warning in front of what is in it.
fn problem_frame(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(mix(SURFACE, WARNING, 7))
        .stroke(Stroke::new(1.0, mix(SURFACE, WARNING, 28)))
        .corner_radius(12.0)
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let (icon, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                icons::paint(ui.painter(), icon, Icon::Warning, WARNING);
                add(ui);
            });
        });
}

/// What is free between the page and its foot, which ends the page without
/// making it scroll.
fn room_at_the_foot(ui: &Ui) -> f32 {
    ui.clip_rect().bottom() - 46.0 - ui.cursor().top()
}

fn foot_text(ui: &mut Ui, text: &str) {
    let response = ui.label(muted(text));
    widgets::automation_id(&response, text);
}

fn foot_dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 20.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
    ui.add_space(8.0 - ui.spacing().item_spacing.x);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ipad(id: u64) -> ClientInfo {
        ClientInfo {
            device_name: "Test iPad".into(),
            device_id: id,
            screen_px: (2420, 1668),
            screen_pt: (1210, 834),
            refresh_hz: 120,
            preferred_fps: 60,
            decoder_caps: 0,
            feature_caps: 0,
            connected_at: Instant::now(),
        }
    }

    /// The short sides are those of an iPad mini and of an iPhone's widest and
    /// narrowest screens, the Duo's two among them.
    #[test]
    fn a_device_with_any_name_is_known_by_its_screen() {
        let kind = |name: &str, screen_pt| {
            let device = ClientInfo {
                device_name: name.into(),
                screen_pt,
                ..ipad(1)
            };
            (device.is_iphone(), device.takes_pencil())
        };
        let (iphone, duo, ipad) = ((true, false), (true, true), (false, true));
        for (screen, expected) in [
            ((744, 1133), ipad),
            ((1366, 1024), ipad),
            ((375, 812), iphone),
            ((956, 440), iphone),
            ((466, 678), duo),
            ((890, 626), duo),
            // Never said: only an iPad's app is that old.
            ((0, 0), ipad),
        ] {
            assert_eq!(kind("Sketchpad", screen), expected, "{screen:?}");
        }
        assert_eq!(kind("iPhone", (0, 0)), iphone);
        assert_eq!(kind("Desk iPad", (0, 0)), ipad);
    }

    #[test]
    fn a_device_without_a_name_of_its_own_is_yours() {
        let shows = |device| {
            about(
                device,
                |device| trf("{device} shows this screen", device),
                || tr("Your iPad shows this screen"),
            )
        };
        assert_eq!(shows("iPad"), "Your iPad shows this screen");
        assert_eq!(shows("Kitchen iPad"), "Kitchen iPad shows this screen");
        assert_eq!(shows("Sam's iPhone"), "Sam's iPhone shows this screen");
        // Whoever the window's other texts are for.
        for owners in [Device::Ipad, Device::Iphone, Device::Either] {
            i18n::set_device(owners);
            assert_eq!(shows("iPad"), "Your iPad shows this screen");
            let iphone = shows("iPhone");
            assert_eq!(iphone, "Your iPhone shows this screen");
            let id = i18n::automation(&iphone).unwrap().id;
            assert_eq!(id, "Your iPad shows this screen");
        }
        i18n::set_device(Device::Ipad);
    }

    #[test]
    fn a_short_desk_omits_alternatives_that_would_shrink_the_squares() {
        let address = "192.168.254.253:65535";
        let cards = [
            [192, 168, 254, 253],
            [192, 168, 252, 251],
            [192, 168, 250, 249],
            [192, 168, 248, 247],
        ]
        .map(std::net::Ipv4Addr::from);
        let h = "b6f8d130c712ea40920c1f41683dbda8";
        for version in ["0.4.1", "0.4.1-beta.20261226.999"] {
            let base =
                format!("eternaldisplay://{address}?t={h}&v=3&h={h}&n={h}&s={h}{h}&hv={version}");
            let primary = qrcode::QrCode::new(base.as_bytes()).unwrap();
            let compact =
                qrcode::QrCode::with_error_correction_level(base.as_bytes(), qrcode::EcLevel::L)
                    .unwrap();
            for count in [1, 4] {
                let link = with_alternates(Zeroizing::new(base.clone()), address, &cards[..count]);
                let all = qrcode::QrCode::new(link.as_bytes()).unwrap();
                let code = desk::PairingCode::new(&link, base.len()).unwrap();
                for scale in [0.8, 1.0, 1.25] {
                    let tile = desk::CODE * scale;
                    for dpi in [1.0, 1.25, 1.5] {
                        let shown = code.for_tile(tile, dpi);
                        let fits =
                            |qr: &qrcode::QrCode| desk::module_pixels(tile, dpi, qr.width()) >= 2.0;
                        assert!(
                            fits(shown),
                            "{version}, {count} addresses, {scale} at {dpi}"
                        );
                        let expected = if fits(&all) {
                            &all
                        } else if fits(&primary) {
                            &primary
                        } else {
                            &compact
                        };
                        assert_eq!(shown.to_colors(), expected.to_colors());
                    }
                }
            }
        }
    }

    #[test]
    fn qr_keeps_the_primary_address_and_pairing_fields_first() {
        let cards =
            [[192, 168, 1, 2], [169, 254, 1, 2], [10, 0, 0, 2]].map(std::net::Ipv4Addr::from);
        let address = "192.168.1.2:2345";
        for query in ["", "?t=00112233445566778899aabbccddeeff"] {
            let base = format!("eternaldisplay://{address}{query}");
            let original = || Zeroizing::new(base.clone());
            let separator = if query.is_empty() { '?' } else { '&' };
            assert_eq!(
                *with_alternates(original(), address, &cards),
                format!("{base}{separator}alt=10.0.0.2")
            );
            assert_eq!(*with_alternates(original(), address, &cards[1..]), base);
        }
    }

    /// The code in the window carries a key that runs out, never the one
    /// that lasts, and none while pairing is off.
    #[test]
    fn the_qr_code_never_carries_the_lasting_key() {
        let lasting = [0x22; 16];
        let shared = SharedControl::new(0, 1_000_000);
        shared.pairing.lock().configure(true, lasting);
        let shown = link("192.0.2.10:9876", &shared).unwrap();
        let key = shown.strip_prefix("eternaldisplay://192.0.2.10:9876?t=");
        assert_eq!(key.map(str::len), Some(32), "{shown:?}");
        assert!(!shown.contains(&crate::pairing::token_hex(&lasting)));
        shared.pairing.lock().required = false;
        assert_eq!(
            *link("192.0.2.10:9876", &shared).unwrap(),
            "eternaldisplay://192.0.2.10:9876"
        );
    }

    /// [`Home::stage`] for a connected iPad.
    fn stage(home: &mut Home, info: &ClientInfo, picture: bool, ready: bool, now: f64) -> Stage {
        let ipad = Connected {
            info,
            picture,
            ready,
            waits: false,
        };
        // Asking for the code no longer matters once it is in.
        home.stage(Some(ipad), Some("Test iPad"), now)
    }

    #[test]
    fn an_ipad_is_live_from_its_first_picture() {
        let mut home = Home::default();
        let info = ipad(7);
        assert_eq!(home.stage(None, None, 0.0), Stage::Waiting);
        assert_eq!(
            home.stage(None, Some("Test iPad"), 1.0),
            Stage::Pairing("Test iPad".into())
        );
        assert_eq!(
            stage(&mut home, &info, false, true, 2.0),
            Stage::Starting(Pace::Usual, false)
        );
        assert_eq!(stage(&mut home, &info, true, true, 3.0), Stage::Live);
        // Another size restarts the stream and its count of pictures.
        assert_eq!(stage(&mut home, &info, false, true, 4.0), Stage::Live);
        assert_eq!(home.live_for(4.0), 1.0);
        let slow = ClientInfo {
            connected_at: Instant::now() - Duration::from_secs_f64(LATE),
            ..ipad(9)
        };
        assert_eq!(
            stage(&mut home, &slow, false, true, 5.0),
            Stage::Starting(Pace::Slow, true)
        );
    }

    /// A picture of the main screen is not the second screen, neither at the
    /// start nor when the user changes to it later.
    #[test]
    fn an_ipad_is_no_second_screen_before_windows_has_one() {
        let mut home = Home::default();
        let info = ipad(7);
        let mut at = |ready, now| stage(&mut home, &info, true, ready, now);
        assert_eq!(at(false, 1.0), Stage::Starting(Pace::Usual, false));
        assert_eq!(at(true, 2.0), Stage::Live);
        // It takes its time from the click, however long the iPad is in.
        assert_eq!(at(false, 100.0), Stage::Starting(Pace::Usual, false));
        assert_eq!(at(false, 103.0), Stage::Starting(Pace::Usual, false));
        assert_eq!(at(false, 100.0 + LATE), Stage::Starting(Pace::Slow, true));
        assert_eq!(at(true, 107.0), Stage::Live);
        assert_eq!(at(false, 200.0), Stage::Starting(Pace::Usual, false));
    }

    /// While this app waits between two changes that is what the page says,
    /// with Cancel from when it takes long to the end. Windows' own time
    /// counts from the end of the wait.
    #[test]
    fn windows_is_slow_only_once_this_app_no_longer_waits() {
        let mut home = Home::default();
        let info = ipad(7);
        assert_eq!(stage(&mut home, &info, true, true, 1.0), Stage::Live);
        let mut at = |waits, now| {
            let ipad = Connected {
                info: &info,
                picture: true,
                ready: false,
                waits,
            };
            home.stage(Some(ipad), None, now)
        };
        assert_eq!(at(true, 2.0), Stage::Starting(Pace::Waits, false));
        assert_eq!(at(true, 2.0 + LATE), Stage::Starting(Pace::Waits, true));
        assert_eq!(at(true, 11.0), Stage::Starting(Pace::Waits, true));
        assert_eq!(at(false, 11.5), Stage::Starting(Pace::Usual, true));
        assert_eq!(at(false, 11.0 + LATE), Stage::Starting(Pace::Slow, true));
    }

    /// The cable takes over with a connection of its own, and Wi-Fi that
    /// drops for a moment comes back the same way.
    #[test]
    fn an_ipad_back_within_moments_goes_on_where_it_was() {
        let mut home = Home::default();
        stage(&mut home, &ipad(7), true, true, 10.0);
        assert_eq!(home.stage(None, None, 11.0), Stage::Waiting);
        // Nothing is claimed until its new picture, and the visit goes on.
        let back = ipad(7);
        assert_eq!(
            stage(&mut home, &back, false, true, 12.0),
            Stage::Starting(Pace::Usual, false)
        );
        assert_eq!(stage(&mut home, &back, true, true, 13.0), Stage::Live);
        assert_eq!(home.live_for(13.0), 3.0);
        // Another iPad, or the same one much later, starts afresh.
        assert_eq!(stage(&mut home, &ipad(8), true, true, 14.0), Stage::Live);
        assert_eq!(home.live_for(14.0), 0.0);
        stage(&mut home, &ipad(8), true, true, 60.0);
        assert_eq!(home.live_for(60.0), 0.0);
    }

    #[test]
    fn connecting_another_ipad_ends_the_wait_for_it() {
        let mut home = Home {
            another: true,
            ..Default::default()
        };
        home.stage(None, None, 0.0);
        assert!(home.another);
        stage(&mut home, &ipad(8), false, true, 1.0);
        assert!(!home.another);
    }

    #[test]
    fn mirror_says_where_the_bars_are() {
        let ipad = (2420, 1668);
        let bars = |pc, ipad| mirror_text(Platform::Windows, pc, ipad, false);
        assert!(bars((1920, 1080), ipad).contains("above and below"));
        assert!(bars((1280, 1024), ipad).contains("both sides"));
        assert!(!bars((2420, 1668), ipad).contains("bars"));
        // The iPad says its size the way it is held.
        assert!(bars((1920, 1080), (1668, 2420)).contains("above and below"));

        let trims = |pc, ipad| mirror_text(Platform::Windows, pc, ipad, true);
        assert!(trims((1920, 1080), ipad).contains("left and right"));
        assert!(trims((1280, 1024), ipad).contains("top and bottom"));
        assert_eq!(trims((2420, 1668), ipad), bars((2420, 1668), ipad));
    }
}
