//! Home: the desk with the PC and the iPad, and under it the one thing to do
//! now. While the PC waits, that is how to connect; once an iPad shows a
//! picture, what it does.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, vec2, Align, Color32, Frame, Layout, Margin, Painter, Pos2, Rect, RichText, Sense, Shape,
    Stroke, StrokeKind, Ui,
};
use qrcode::QrCode;
use tracing::warn;

use super::connection_check::InTheWay;
use super::desk::{self, Desk, Mark, Shows};
use super::icons::{self, Icon};
use super::notices::{apple_devices_action, INSTALLER_URL};
use super::theme::*;
use super::widgets::{self, Card, CardKind, Dot, Tone};
use super::{
    open_windows_page, AnalyzerApp, ClientSnapshot, Copied, ScreenMode, StatsSnapshot, StreamState,
};
use crate::capture::ResolutionMenu;
use crate::i18n::{tr, trf};
use crate::settings::KnownIpad;
use crate::transport::session::ClientInfo;
use crate::vdd_settings::Orientation;

/// Windows usually has the second screen up well before this.
const LATE: Duration = Duration::from_secs(6);
/// The first picture is on the iPad for this long before the one question.
const ASK_AFTER: f64 = 1.2;
/// An iPad that comes back this soon never left: it moved to the cable, or
/// its Wi-Fi dropped.
const SAME_VISIT: f64 = 5.0;
/// A cable the iPad doesn't use yet may be about to take over.
const CABLE_SETTLES: f64 = 4.0;
/// Windows' arrangement is read again this often.
const READ_DESK_EVERY: f64 = 1.0;
/// An iPad's width over its height, before one says.
const IPAD_SHAPE: f32 = 4.0 / 3.0;

/// What the home page keeps between frames, in the window's own seconds.
#[derive(Default)]
pub(super) struct Home {
    /// The iPad that has shown a picture, while it is connected.
    live: Option<Live>,
    /// The user wants the code though an iPad is known.
    another: bool,
    /// An unused cable has been in since.
    cable_since: Option<f64>,
    /// "What happened" about the second screen is open.
    explain: bool,
    desk_read: Option<f64>,
    qr: Option<(String, QrCode)>,
}

struct Live {
    ipad: u64,
    since: f64,
    seen: f64,
}

/// Where a connection stands.
#[derive(Debug, PartialEq, Eq)]
enum Stage {
    Waiting,
    /// This device asked to connect without the code.
    Pairing(String),
    /// Connected, no picture yet; `true` once that takes long.
    Starting(bool),
    Live,
}

impl Home {
    fn stage(
        &mut self,
        ipad: Option<(&ClientInfo, bool)>,
        asking: Option<&str>,
        now: f64,
    ) -> Stage {
        let Some((info, picture)) = ipad else {
            return match asking {
                Some(name) => Stage::Pairing(name.to_string()),
                None => Stage::Waiting,
            };
        };
        self.another = false;
        let back = self
            .live
            .as_ref()
            .is_some_and(|live| live.ipad == info.device_id && now - live.seen < SAME_VISIT);
        if !back && !picture {
            self.live = None;
            return Stage::Starting(info.connected_at.elapsed() >= LATE);
        }
        match &mut self.live {
            Some(live) if back => live.seen = now,
            live => {
                *live = Some(Live {
                    ipad: info.device_id,
                    since: now,
                    seen: now,
                })
            }
        }
        Stage::Live
    }

    /// How long the iPad has shown a picture.
    fn live_for(&self, now: f64) -> f64 {
        self.live.as_ref().map_or(0.0, |live| now - live.since)
    }
}

/// The three text sizes among the iPad's second screen sizes: its own, with
/// the most room, then about three quarters and half as wide, the same
/// shape. None when it offers fewer.
fn text_sizes(menu: &ResolutionMenu) -> Option<[(u32, u32); 3]> {
    let own = *menu.sizes.first()?;
    let shape = |(w, h): (u32, u32)| f64::from(w) / f64::from(h);
    let same_shape = || {
        menu.sizes
            .iter()
            .copied()
            .filter(|&size| Some(size) != menu.odd && (shape(size) / shape(own) - 1.0).abs() < 0.01)
    };
    let nearest = |part: f64| {
        let off = |size: (u32, u32)| (f64::from(size.0) / f64::from(own.0) - part).abs();
        same_shape().min_by(|a, b| off(*a).total_cmp(&off(*b)))
    };
    let sizes = [own, nearest(0.75)?, nearest(0.5)?];
    (sizes[0] != sizes[1] && sizes[1] != sizes[2] && sizes[0] != sizes[2]).then_some(sizes)
}

/// Why Mirror leaves bars, from the shapes of both screens.
fn mirror_text(pc: (u32, u32), ipad: (u16, u16)) -> &'static str {
    let long = f32::from(ipad.0.max(ipad.1)).max(1.0);
    let short = f32::from(ipad.0.min(ipad.1)).max(1.0);
    let wider = pc.0.max(1) as f32 / pc.1.max(1) as f32 / (long / short);
    if wider > 1.02 {
        tr("Your PC screen is wider than the iPad, so there are bars above and below.")
    } else if wider < 0.98 {
        tr("Your PC screen is taller than the iPad, so there are bars on both sides.")
    } else {
        tr("The iPad shows the same picture as your PC.")
    }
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
        self.notices(ui, snap);
        self.ipad_update_notice(ui, client);
        self.feedback_ask_card(ui, client);

        let now = ui.input(|input| input.time);
        if self
            .home
            .desk_read
            .is_none_or(|read| now - read >= READ_DESK_EVERY)
        {
            self.home.desk_read = Some(now);
            crate::arrangement::refresh(&self.control.shared);
        }
        let picture = self.tablet_mode()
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
        let was_live = self.home.live.is_some();
        let stage = self.home.stage(
            client.info.as_ref().map(|info| (info, picture)),
            asking.as_deref(),
            now,
        );
        if let (Stage::Live, false, Some(info)) = (&stage, was_live, &client.info) {
            self.remember_ipad(info);
        }

        // The desk leaves room for what is under it in a low window.
        let scale = (ui.available_width() / (desk::CANVAS.x + 2.0))
            .min((window.y - 372.0) / desk::CANVAS.y)
            .clamp(0.8, 1.25);
        let way = self.in_the_way(snap, client);
        self.draw_desk(ui, snap, client, &stage, way.as_ref(), scale);
        ui.add_space(6.0);
        let shown = widgets::appear(ui, ui.id().with(("under-desk", stage_id(&stage))), 0.24);
        ui.add_space((1.0 - shown) * 8.0);
        ui.scope(|ui| {
            ui.set_opacity(shown);
            ui.spacing_mut().item_spacing.y = 0.0;
            match &stage {
                Stage::Waiting => self.waiting(ui, snap, way.as_ref()),
                Stage::Pairing(name) => self.pairing(ui, name),
                Stage::Starting(late) => self.starting(ui, *late),
                Stage::Live => {
                    if let Some(info) = &client.info {
                        self.live(ui, snap, client, info, now);
                    }
                }
            }
        });
    }

    /// Something on this PC needs the user: more than a stream that is off,
    /// and more than a network that may still be coming up.
    pub(super) fn home_warns(&self, snap: &StatsSnapshot, client: &ClientSnapshot) -> bool {
        use super::connection_check::Action;
        self.in_the_way(snap, client)
            .is_some_and(|way| !matches!(way.action, Action::Start | Action::Network))
            || client.info.is_some()
                && self.screen_mode() == ScreenMode::Second
                && self.second_screen_problem().is_some()
    }

    fn remember_ipad(&mut self, info: &ClientInfo) {
        let ipad = KnownIpad {
            id: info.device_id,
            name: info.device_name.clone(),
        };
        if self.last_ipad.as_ref() != Some(&ipad) {
            self.last_ipad = Some(ipad);
            self.persist_settings();
        }
    }

    /// The iPad this page waits for by name.
    fn expected_ipad(&self) -> Option<&KnownIpad> {
        self.last_ipad.as_ref().filter(|_| !self.home.another)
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
        let mode = self.screen_mode();
        let failed = mode == ScreenMode::Second && self.second_screen_problem().is_some();
        let extended = mode == ScreenMode::Second && !failed;
        let up = *shared.vdd_status.lock() == crate::control::VddStatus::Active;
        let expected = self.expected_ipad().cloned();
        let blocked = way.filter(|way| !way.cable_only);
        if *stage == Stage::Waiting && blocked.is_none() && expected.is_none() {
            self.encode_qr(snap);
        }

        let now = ui.input(|input| input.time);
        let arriving = *stage == Stage::Live && self.cable_arriving(snap, client, now);
        let shows = match stage {
            Stage::Waiting if expected.is_some() => Shows::Outline,
            Stage::Waiting if blocked.is_some() => Shows::Dark,
            Stage::Waiting => Shows::Code(self.home.qr.as_ref().map(|(_, code)| code)),
            Stage::Pairing(_) | Stage::Starting(_) => Shows::Dark,
            Stage::Live if mode == ScreenMode::Tablet => Shows::Drawing,
            Stage::Live if extended && !up => Shows::Dark,
            Stage::Live if extended => Shows::Second {
                zoom: crate::capture::vdd_resolution_menu(&shared).map_or(1.0, |menu| {
                    let own = menu.sizes.first().map_or(1, |size| size.0);
                    let less = own as f32 / menu.current.0.max(1) as f32 - 1.0;
                    1.0 + 0.5 * less.clamp(0.0, 1.2)
                }),
            },
            Stage::Live => Shows::Mirror,
        };
        let connected = client.info.as_ref();
        let ipad = match (stage, connected, &expected) {
            (Stage::Pairing(name), ..) => name.clone(),
            (_, Some(info), _) => info.device_name.clone(),
            (_, _, Some(known)) => known.name.clone(),
            _ if blocked.is_some() => tr("Your iPad").to_string(),
            _ => tr("Your iPad goes here").to_string(),
        };
        let id = connected
            .map(|info| info.device_id)
            .or(expected.as_ref().map(|known| known.id))
            .unwrap_or(0);
        let upright = mode == ScreenMode::Second
            && self.settings_vdd_match
            && self.settings_vdd_orientation == Orientation::Portrait;
        let shape = connected.map_or(IPAD_SHAPE, |info| {
            let (w, h) = (f32::from(info.screen_px.0), f32::from(info.screen_px.1));
            if w.min(h) > 0.0 {
                (w.max(h) / w.min(h)).clamp(1.0, 2.4)
            } else {
                IPAD_SHAPE
            }
        });

        let state = StreamState::of(snap, client);
        let (status, status_color, status_dot) = match stage {
            Stage::Live if failed => (tr("Mirroring for now"), WARNING, Dot::Idle),
            Stage::Live if state == StreamState::Paused => (tr("Paused"), WARNING, Dot::Idle),
            Stage::Live if client.on_usb() => (tr("Connected by cable"), ACCENT, Dot::Live),
            Stage::Live if arriving => (tr("Moving to the cable"), ACCENT, Dot::Live),
            Stage::Live => (tr("Connected over Wi-Fi"), ACCENT, Dot::Live),
            Stage::Starting(_) => (tr("Starting"), ACCENT, Dot::Ready),
            Stage::Pairing(_) => (tr("Waiting for the code"), ACCENT, Dot::Ready),
            Stage::Waiting => match way {
                Some(way) => (way.status, WARNING, Dot::Idle),
                None if state != StreamState::Ready => (tr("Starting"), WARNING, Dot::Idle),
                None => (tr("Ready for your iPad"), ACCENT, Dot::Ready),
            },
        };
        let screens = shared.desk.screens();
        let pc = crate::discovery::hostname().unwrap_or_else(|| tr("This PC").to_string());
        let put = desk::show(
            ui,
            &Desk {
                screens: &screens,
                pc: &pc,
                ipad: &ipad,
                shape: if upright { 1.0 / shape } else { shape },
                shows,
                side: shared.desk.side(id),
                movable: *stage == Stage::Live && extended && up,
                live: *stage == Stage::Live,
                status,
                status_color,
                status_dot,
                mark: match stage {
                    Stage::Waiting if blocked.is_some() => Some(Mark::Between),
                    Stage::Live if failed => Some(Mark::OnIpad),
                    _ => None,
                },
            },
            scale,
        );
        if let Some(side) = put {
            crate::capture::second_screen::put_ipad(&shared, side);
        }
    }

    /// A cable went in moments ago, and the iPad still uses Wi-Fi.
    fn cable_arriving(&mut self, snap: &StatsSnapshot, client: &ClientSnapshot, now: f64) -> bool {
        if client.on_usb() || snap.usb_cabled_devices == 0 {
            self.home.cable_since = None;
            return false;
        }
        let since = *self.home.cable_since.get_or_insert(now);
        snap.usb_service_reachable && now - since < CABLE_SETTLES
    }

    /// The code an iPad scans: this PC's address and pairing key. Encoded
    /// again only when they change.
    fn encode_qr(&mut self, snap: &StatsSnapshot) {
        let address = if snap.listen_addr.is_empty() {
            self.control.shared.target_addr.lock().to_string()
        } else {
            snap.listen_addr.clone()
        };
        let url = format!(
            "eternaldisplay://{address}?t={}",
            crate::pairing::token_hex(&self.control.shared.pairing.lock().token())
        );
        if self
            .home
            .qr
            .as_ref()
            .is_some_and(|(shown, _)| *shown == url)
        {
            return;
        }
        self.home.qr = match QrCode::new(url.as_bytes()) {
            Ok(code) => Some((url, code)),
            Err(error) => {
                warn!(%error, "Failed to encode QR code");
                None
            }
        };
    }

    // ── Waiting ─────────────────────────────────────────────────────────────

    fn waiting(&mut self, ui: &mut Ui, snap: &StatsSnapshot, way: Option<&InTheWay>) {
        let blocked = way.is_some_and(|way| !way.cable_only);
        if let Some(way) = way {
            ui.add_space(8.0);
            problem_card(ui, &way.title, &way.body, |ui| {
                self.action_button(ui, way.action, snap)
            });
            ui.add_space(12.0);
        }
        let expected = self.expected_ipad().map(|known| known.name.clone());
        if !blocked {
            if way.is_none() {
                let (title, body) = match &expected {
                    Some(name) => (
                        tr("Ready when you are").to_string(),
                        trf(
                            "Open EternalMonitor on {device}. It connects by itself.",
                            &[("device", name)],
                        ),
                    ),
                    None if self.last_ipad.is_some() => (
                        tr("Connect another iPad").to_string(),
                        tr("Pick whichever is easiest. This window waits for you.").to_string(),
                    ),
                    None if self.windows_10() => (
                        tr("Use your iPad as a screen for this PC").to_string(),
                        tr("Pick whichever is easiest. This window waits for you.").to_string(),
                    ),
                    None => (
                        tr("Turn your iPad into a second screen").to_string(),
                        tr("Pick whichever is easiest. This window waits for you.").to_string(),
                    ),
                };
                headline(ui, &title, &body);
            }
            if expected.is_none() {
                ways_to_connect(ui);
            }
        }
        self.foot(ui, |app, ui| {
            if widgets::quiet_link(ui, tr("My iPad can't find this PC")).clicked() {
                app.check_connection(snap);
            }
            let Some(known) = app.last_ipad.clone() else {
                return;
            };
            if app.home.another {
                let back = trf("Back to {device}", &[("device", &known.name)]);
                if widgets::quiet_link(ui, &back).clicked() {
                    app.home.another = false;
                }
            } else if !blocked && widgets::quiet_link(ui, tr("Connect another iPad")).clicked() {
                app.refresh_listen_addr();
                app.home.another = true;
            }
        });
    }

    fn windows_10(&self) -> bool {
        #[cfg(debug_assertions)]
        if std::env::var("ETERNAL_SIMULATE_PROBLEM").is_ok_and(|name| name == "windows-10") {
            return true;
        }
        crate::capture::second_screen::windows_unsupported(&self.control.shared)
    }

    // ── Connecting ──────────────────────────────────────────────────────────

    fn pairing(&mut self, ui: &mut Ui, device: &str) {
        let (code, paused) = {
            let pairing = self.control.shared.pairing.lock();
            (
                format!("{:06}", pairing.code()),
                pairing.code_pairing_paused(Instant::now()),
            )
        };
        let (mut resume, mut not_mine) = (false, false);
        ui.vertical_centered(|ui| {
            ui.add_space(12.0);
            if let Some(left) = paused {
                widgets::wrapped(ui, tr("Too many wrong codes"), title);
                ui.add_space(6.0);
                widgets::wrapped(ui, &code_pairing_paused_text(left), muted);
                ui.add_space(14.0);
                resume = widgets::button(ui, Tone::Primary, None, tr("Show a new code")).clicked();
            } else {
                widgets::wrapped(
                    ui,
                    &trf("Type this code on {device}", &[("device", device)]),
                    title,
                );
                ui.add_space(10.0);
                let shown = format!("{} {}", &code[..3], &code[3..]);
                let text = mono(&shown, 44.0).color(ACCENT).extra_letter_spacing(5.0);
                ui.add(egui::Label::new(text).wrap_mode(egui::TextWrapMode::Extend));
                ui.add_space(8.0);
                widgets::wrapped(
                    ui,
                    tr("Only this once. It stops anyone else on your Wi-Fi from connecting."),
                    muted,
                );
            }
            ui.add_space(8.0);
            not_mine = widgets::button(ui, Tone::Ghost, None, tr("That's not my iPad")).clicked();
        });
        if resume {
            self.resume_code_pairing();
        }
        if not_mine {
            // Whoever asked may have seen the code: the next one is new.
            self.control.shared.session.lock().dismiss_asking();
            self.new_pairing_code();
        }
    }

    fn starting(&mut self, ui: &mut Ui, late: bool) {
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
            let body = match (late, mode) {
                (true, _) => {
                    tr("Windows is taking its time. Nothing is wrong yet, this keeps trying.")
                }
                (false, ScreenMode::Second) => tr("Your screen may blink once. That's normal."),
                (false, _) => tr("This takes a moment."),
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
    ) {
        let mode = self.screen_mode();
        if mode == ScreenMode::Second && self.second_screen_problem().is_some() {
            self.second_screen_card(ui);
        } else {
            let device = [("device", info.device_name.as_str())];
            let (title, body) = match mode {
                ScreenMode::Second => (
                    trf("{device} is your second screen", &device),
                    tr("Drag it to where it sits on your desk. Then move windows across that edge."),
                ),
                ScreenMode::Mirror => (
                    trf("{device} shows this screen", &device),
                    mirror_text(snap.capture_resolution, info.screen_px),
                ),
                ScreenMode::Tablet => (
                    trf("{device} is your drawing tablet", &device),
                    tr("Draw on the iPad and watch this screen."),
                ),
            };
            headline(ui, &title, body);
        }
        self.mode_cards(ui, mode, snap.pipeline_running);
        ui.add_space(12.0);

        if self.ask_start_on_boot && self.settings_start_on_boot {
            // Already on: nothing to ask.
            self.answer_start_on_boot(false);
        }
        let wait = ASK_AFTER - self.home.live_for(now);
        if self.ask_start_on_boot && wait <= 0.0 {
            self.start_on_boot_question(ui);
            return;
        }
        if self.ask_start_on_boot {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(wait.max(0.05)));
        }
        self.everyday_controls(ui, mode);
        self.live_foot(ui, snap, client, mode, now);
    }

    fn mode_cards(&mut self, ui: &mut Ui, mode: ScreenMode, running: bool) {
        let second = if self.windows_10() {
            tr("Hit or miss on Windows 10")
        } else {
            tr("More room for your windows")
        };
        let modes = [ScreenMode::Second, ScreenMode::Mirror, ScreenMode::Tablet];
        let card = |of: ScreenMode, title, body| Card {
            kind: CardKind::Choice(mode == of),
            title,
            body,
        };
        let cards = [
            card(ScreenMode::Second, tr("Second screen"), second),
            card(
                ScreenMode::Mirror,
                tr("Mirror"),
                tr("Same picture as your PC"),
            ),
            card(
                ScreenMode::Tablet,
                tr("Graphics tablet"),
                tr("Draw here, watch your PC"),
            ),
        ];
        let responses = widgets::card_row(ui, [1.0; 3], 30.0, cards, |painter, n, at, color| {
            paint_mode(painter, modes[n], at, color)
        });
        for (response, chosen) in responses.iter().zip(modes) {
            if response.clicked() {
                self.home.explain = false;
                self.set_screen_mode(chosen, running);
            }
        }
    }

    /// Sound, turning and text size, on as many rows as they need in this
    /// language, and Disconnect across from them.
    fn everyday_controls(&mut self, ui: &mut Ui, mode: ScreenMode) {
        let disconnect = tr("Disconnect");
        let width = widgets::button_width(ui, None, disconnect);
        let mut leave = false;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let room = ui.available_width() - width - 14.0;
            ui.allocate_ui_with_layout(vec2(room, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(room);
                self.picture_and_sound(ui, mode);
            });
            leave = widgets::button(ui, Tone::Danger, None, disconnect).clicked();
        });
        if leave {
            self.control.shared.disconnect_ipad();
        }
    }

    fn picture_and_sound(&mut self, ui: &mut Ui, mode: ScreenMode) {
        let shared = self.control.shared.clone();
        let sound = shared
            .audio_enabled
            .load(std::sync::atomic::Ordering::SeqCst);
        let upright = self.settings_vdd_orientation == Orientation::Portrait;
        // Both belong to a second screen in the iPad's own shape.
        let shapes = mode == ScreenMode::Second
            && self.settings_vdd_match
            && self.second_screen_problem().is_none();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
            let label = if sound {
                tr("Sound on iPad")
            } else {
                tr("Sound on PC")
            };
            let hears = mode != ScreenMode::Tablet;
            if widgets::button_ex(ui, Tone::Secondary, Some(Icon::Speaker), label, hears, 0.0)
                .clicked()
            {
                self.set_stream_audio(!sound);
            }
            let label = if upright {
                tr("Turn sideways")
            } else {
                tr("Turn upright")
            };
            if widgets::button_ex(ui, Tone::Secondary, Some(Icon::Turn), label, shapes, 0.0)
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
            if let Some((current, sizes)) =
                menu.and_then(|menu| Some((menu.current, text_sizes(&menu)?)))
            {
                let label = tr("Text size");
                let response = ui.label(RichText::new(label).size(13.0).color(TEXT_MUTED));
                widgets::automation_id(&response, label);
                let chosen = sizes.iter().position(|size| *size == current);
                let names = [tr("More room"), tr("Normal"), tr("Bigger text")];
                if let Some(picked) = widgets::letter_sizes(ui, chosen, names) {
                    crate::capture::click_vdd_resolution(&shared, sizes[picked]);
                }
            }
        });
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
        if mode == ScreenMode::Second && self.control.shared.desk.failed() {
            self.foot(ui, |_, ui| {
                foot_text(
                    ui,
                    tr("Windows didn't move the screen, so it stays where it was."),
                );
                if widgets::quiet_link(ui, tr("Arrange it in Windows")).clicked() {
                    open_windows_page("ms-settings:display");
                }
            });
        } else if unused {
            self.foot(ui, |app, ui| {
                foot_dot(ui, WARNING);
                foot_text(
                    ui,
                    tr("The cable is plugged in, but you're still on Wi-Fi."),
                );
                if snap.usb_service_reachable {
                    if widgets::quiet_link(ui, tr("Use the cable")).clicked() {
                        app.check_connection(snap);
                    }
                } else {
                    apple_devices_action(ui, snap.apple_devices_installed);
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
        }
    }

    fn start_on_boot_question(&mut self, ui: &mut Ui) {
        let mut answer = None;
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
                    widgets::wrapped(ui, tr("Open EternalMonitor when Windows starts?"), strong);
                    widgets::wrapped(ui, tr("Next time, just open the app on your iPad."), muted);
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
    }

    fn answer_start_on_boot(&mut self, yes: bool) {
        self.ask_start_on_boot = false;
        if yes {
            self.set_start_on_boot(true);
        }
        self.persist_settings();
    }

    /// The second screen isn't there, so the iPad mirrors: one way to try
    /// again, and what happened for whoever wants it, or needs it.
    fn second_screen_card(&mut self, ui: &mut Ui) {
        let Some(notice) = self.second_screen_problem() else {
            return;
        };
        let failure = crate::capture::second_screen::notice_failure(&self.control.shared);
        let explained = self.home.explain || notice.must_read(failure);
        let (mut retry, mut explain) = (false, false);
        ui.add_space(8.0);
        problem_card(
            ui,
            tr("The second screen didn't start"),
            tr("Your iPad shows your main screen until this is fixed."),
            |ui| {
                if notice.retry {
                    retry = widgets::button(ui, Tone::Primary, None, tr("Try again")).clicked();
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
                widgets::paragraph(ui, muted(&notice.body));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 18.0;
                    if notice.installer {
                        widgets::link(ui, "Download installer", INSTALLER_URL);
                    }
                    copy_logs = widgets::quiet_link(ui, "Copy logs").clicked();
                });
            });
            if let Some(text) = copy_logs.then(crate::logging::session_log_text).flatten() {
                self.copy(ui.ctx(), Copied::Logs, text);
            }
        }
        ui.add_space(12.0);
        self.home.explain |= explain;
        if retry {
            self.home.explain = false;
            self.restart_stream();
        }
    }

    /// Small print at the bottom of the window, or under the rest when there
    /// is no room to spare.
    fn foot(&mut self, ui: &mut Ui, add: impl FnOnce(&mut Self, &mut Ui)) {
        let spare = ui.clip_rect().bottom() - 48.0 - ui.cursor().top();
        ui.add_space(spare.max(14.0));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(18.0, 4.0);
            add(self, ui);
        });
    }
}

fn stage_id(stage: &Stage) -> u8 {
    match stage {
        Stage::Waiting => 0,
        Stage::Pairing(_) => 1,
        Stage::Starting(_) => 2,
        Stage::Live => 3,
    }
}

/// Why no code is shown, for how long, and what still works.
pub(super) fn code_pairing_paused_text(left: Duration) -> String {
    let minutes = left.as_secs().div_ceil(60).max(1);
    trf(
        "No code works for the next {minutes} min. The QR code and a cable still do.",
        &[("minutes", &minutes.to_string())],
    )
}

fn title(text: String) -> RichText {
    RichText::new(text)
        .family(semibold())
        .size(21.0)
        .color(TEXT)
}

fn headline(ui: &mut Ui, text: &str, body: &str) {
    ui.add_space(6.0);
    widgets::wrapped(ui, text, title);
    ui.add_space(3.0);
    widgets::wrapped(ui, body, |text| {
        RichText::new(text).size(BODY).color(TEXT_MUTED)
    });
    ui.add_space(13.0);
}

fn ways_to_connect(ui: &mut Ui) {
    let open = trf(
        "Tap {pc} on your iPad.",
        &[(
            "pc",
            &crate::discovery::hostname().unwrap_or_else(|| tr("This PC").to_string()),
        )],
    );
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
                tr("Open EternalMonitor on your iPad and tap Scan QR code."),
            ),
            card(false, tr("Tap this PC"), &open),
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

/// The PC and the iPad in one mode, 62 by 30.
fn paint_mode(painter: &Painter, mode: ScreenMode, at: Pos2, color: Color32) {
    let p = |x: f32, y: f32| at + vec2(x, y);
    let r = |x, y, w, h| Rect::from_min_size(p(x, y), vec2(w, h));
    let stroke = Stroke::new(1.6, color);
    for screen in [r(1.0, 1.0, 34.0, 22.0), r(41.0, 7.0, 20.0, 16.0)] {
        painter.rect_stroke(screen, 3.0, stroke, StrokeKind::Middle);
    }
    painter.line_segment([p(18.0, 23.0), p(18.0, 28.0)], stroke);
    painter.line_segment([p(12.0, 28.5), p(24.0, 28.5)], stroke);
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

/// `text` on the left and `controls`, `width` wide, at the right, level with
/// its middle.
fn split(ui: &mut Ui, width: f32, text: impl FnOnce(&mut Ui), controls: impl FnOnce(&mut Ui)) {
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

fn raised_card(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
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
fn problem_card(ui: &mut Ui, title: &str, body: &str, action: impl FnOnce(&mut Ui)) {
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
        });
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
            refresh_hz: 120,
            preferred_fps: 60,
            decoder_caps: 0,
            feature_caps: 0,
            connected_at: Instant::now(),
        }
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
        let connected = |home: &mut Home, info, picture, now| {
            // Asking for the code no longer matters once it is in.
            home.stage(Some((info, picture)), Some("Test iPad"), now)
        };
        assert_eq!(
            connected(&mut home, &info, false, 2.0),
            Stage::Starting(false)
        );
        assert_eq!(connected(&mut home, &info, true, 3.0), Stage::Live);
        // A mode change restarts the stream and its count of pictures.
        assert_eq!(connected(&mut home, &info, false, 4.0), Stage::Live);
        assert_eq!(home.live_for(4.0), 1.0);
        let slow = ClientInfo {
            connected_at: Instant::now() - LATE,
            ..ipad(9)
        };
        assert_eq!(
            connected(&mut home, &slow, false, 5.0),
            Stage::Starting(true)
        );
    }

    /// The cable takes over with a session of its own, and Wi-Fi that drops
    /// for a moment comes back the same way.
    #[test]
    fn an_ipad_back_within_moments_goes_on_where_it_was() {
        let mut home = Home::default();
        home.stage(Some((&ipad(7), true)), None, 10.0);
        assert_eq!(home.stage(None, None, 11.0), Stage::Waiting);
        assert_eq!(home.stage(Some((&ipad(7), false)), None, 12.0), Stage::Live);
        // Another iPad, or the same one much later, starts afresh.
        assert_eq!(
            home.stage(Some((&ipad(8), false)), None, 13.0),
            Stage::Starting(false)
        );
        home.stage(Some((&ipad(7), true)), None, 14.0);
        assert_eq!(
            home.stage(Some((&ipad(7), false)), None, 60.0),
            Stage::Starting(false)
        );
    }

    #[test]
    fn connecting_another_ipad_ends_the_wait_for_it() {
        let mut home = Home {
            another: true,
            ..Default::default()
        };
        home.stage(None, None, 0.0);
        assert!(home.another);
        home.stage(Some((&ipad(8), false)), None, 1.0);
        assert!(!home.another);
    }

    #[test]
    fn text_sizes_are_the_ipad_s_own_shape_from_most_room_to_biggest_text() {
        for (w, h) in [(2420, 1668), (2752, 2064), (2360, 1640), (2266, 1488)] {
            let sizes = crate::vdd_settings::client_sizes(w, h);
            let menu = ResolutionMenu {
                current: sizes[0],
                saved: sizes[0],
                odd: None,
                sizes,
            };
            let [own, normal, bigger] = text_sizes(&menu).unwrap();
            assert_eq!(own, menu.sizes[0]);
            assert!(own.0 > normal.0 && normal.0 > bigger.0, "{w}x{h}");
            for size in [normal, bigger] {
                let same =
                    f64::from(size.0) * f64::from(own.1) / (f64::from(size.1) * f64::from(own.0));
                assert!((same - 1.0).abs() < 0.01, "{size:?} of {own:?}");
            }
        }
        let one = ResolutionMenu {
            sizes: vec![(1024, 768)],
            current: (1024, 768),
            saved: (1024, 768),
            odd: None,
        };
        assert_eq!(text_sizes(&one), None);
    }

    #[test]
    fn mirror_says_where_the_bars_are() {
        let ipad = (2420, 1668);
        assert!(mirror_text((1920, 1080), ipad).contains("above and below"));
        assert!(mirror_text((1280, 1024), ipad).contains("both sides"));
        assert!(!mirror_text((2420, 1668), ipad).contains("bars"));
        // The iPad says its size the way it is held.
        assert!(mirror_text((1920, 1080), (1668, 2420)).contains("above and below"));
    }
}
