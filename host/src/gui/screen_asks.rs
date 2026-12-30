//! Carries out what the iPad (or an agent, `agent_asks`) asks of the screen, with the functions behind
//! this window's own buttons, and says how the screen is
//! ([`crate::screen_controls`]). A Mac offers no tablet, turning or text
//! size: its second screen keeps the size and shape it was made in.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eternal_wire::v2::control::{
    ScreenState, Wish, FEATURE_SCREEN_CONTROLS, FEATURE_TABLET, FEATURE_WANTS_INPUT, FIT_FILL,
    FIT_WHOLE_PICTURE, MODE_MIRROR, MODE_SECOND_SCREEN, MODE_TABLET, SCREEN_FIT, SCREEN_MODE,
    SCREEN_SIDE, SCREEN_SOUND, SCREEN_TEXT, SCREEN_TOUR, SCREEN_TURN, SIDE_ABOVE, SIDE_BELOW,
    SIDE_BETWEEN, SIDE_LEFT, SIDE_RIGHT, SOUND_NOT_HERE, SOUND_ONLY_HERE, SOUND_ON_BOTH,
    TURN_SIDEWAYS, TURN_UPRIGHT,
};
use tracing::info;

use super::{AnalyzerApp, ClientSnapshot, Platform, ScreenMode};
use crate::arrangement::Side;
use crate::control::VddStatus;
use crate::settings::IpadFit;
use crate::supervisor::CURRENT_GENERATION;
use crate::transport::session::ClientInfo;
use crate::vdd_settings::{Orientation, TextSize};
#[cfg(target_os = "macos")]
use crate::virtual_display::SecondScreenStatus;

/// A restart that hasn't come by then never will.
const RESTART_BY: Duration = Duration::from_secs(20);
/// Windows had this long to change the second screen's size.
const RESIZED_BY: Duration = Duration::from_secs(8);
/// The same to turn it, which can mean turning it off and on.
const TURNED_BY: Duration = Duration::from_secs(40);
/// How often Windows' arrangement is read for an iPad that shows its side.
const READ_DESK_EVERY: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct ScreenAsks {
    #[cfg(feature = "browser-viewer")]
    pub(super) browser: super::browser_screen::BrowserScreen,
    /// The stream that a change of mode replaces, and since when.
    replacing: Option<(u64, Instant)>,
    resizing: Option<Instant>,
    turning: Option<Instant>,
    desk_read: Option<Instant>,
}

impl ScreenAsks {
    /// A change was made that restarts the stream.
    pub(super) fn restarts(&mut self) {
        let generation = CURRENT_GENERATION.load(Ordering::SeqCst);
        self.replacing = Some((generation, Instant::now()));
    }

    /// The second screen is to stand the other way.
    pub(super) fn turns(&mut self) {
        self.turning = Some(Instant::now());
    }

    /// That restart is still to come.
    fn restarting(&mut self) -> bool {
        self.replacing = self.replacing.filter(|(generation, since)| {
            CURRENT_GENERATION.load(Ordering::SeqCst) == *generation && since.elapsed() < RESTART_BY
        });
        self.replacing.is_some()
    }
}

impl AnalyzerApp {
    /// At every pass, also while the window is minimised or in the tray.
    pub(super) fn screen_asks(&mut self, client: &ClientSnapshot) {
        #[cfg(feature = "browser-viewer")]
        self.finish_browser_screen(client);
        let Some(info) = client
            .info
            .as_ref()
            .filter(|info| info.feature_caps & FEATURE_SCREEN_CONTROLS != 0)
        else {
            return;
        };
        let shared = self.control.shared.clone();
        let Some(asker) = shared.session.lock().screen_asker() else {
            return;
        };
        if client.session_id != Some(asker.session) {
            return;
        }
        let mut applied = Vec::new();
        for wish in shared.screen_controls.waiting(asker) {
            // One restart at a time: of the taps made meanwhile only the
            // last is carried out after it. The rest needs the new stream.
            if !matches!(wish.kind, SCREEN_FIT | SCREEN_TOUR | SCREEN_SOUND)
                && self.asks.restarting()
            {
                continue;
            }
            match wish.kind {
                #[cfg(feature = "browser-viewer")]
                _ if client.on_browser() => self.browser_wish(asker.session, wish, info),
                SCREEN_TOUR => self.tour_on_ipad(wish.value, asker.session),
                SCREEN_SOUND => {
                    let plays = wish.value != SOUND_NOT_HERE;
                    *shared.device_plays.lock() = Some((asker.session, plays));
                    if matches!(wish.value, SOUND_ONLY_HERE | SOUND_ON_BOTH) {
                        self.set_computer_plays_too(wish.value == SOUND_ON_BOTH);
                    }
                }
                _ => self.carry_out(wish, info),
            }
            applied.push(wish);
        }
        self.read_desk();
        let now = self.screen_state(info);
        shared.screen_controls.tell(now, &applied);
    }

    /// The second screen's side, for who hears of it while the home page
    /// isn't drawn.
    pub(super) fn read_desk(&mut self) {
        if self.screen_mode() == ScreenMode::Second
            && self
                .asks
                .desk_read
                .is_none_or(|read| read.elapsed() >= READ_DESK_EVERY)
        {
            self.asks.desk_read = Some(Instant::now());
            crate::arrangement::refresh(&self.control.shared);
        }
    }

    /// What isn't possible now is left as it is: the state sent back says so.
    pub(super) fn carry_out(&mut self, wish: Wish, info: &ClientInfo) {
        let shared = self.control.shared.clone();
        let running = crate::stats::PIPELINE_STATS.lock().pipeline_running;
        match (wish.kind, wish.value) {
            (SCREEN_MODE, MODE_SECOND_SCREEN) => {
                if self.screen_mode() != ScreenMode::Second {
                    self.set_screen_mode(ScreenMode::Second, running);
                } else if let Some(problem) = self.second_screen_problem() {
                    // As Try again on the home page.
                    match self.platform {
                        Platform::Windows | Platform::Linux => {
                            self.asks.restarts();
                            self.restart_stream();
                        }
                        // The main screen's picture goes on meanwhile.
                        Platform::Mac if problem.retry => {
                            #[cfg(target_os = "macos")]
                            crate::capture::try_second_screen_again(&shared);
                        }
                        // macOS is still asked for it by itself.
                        Platform::Mac => {}
                    }
                }
            }
            (SCREEN_MODE, MODE_MIRROR) => self.set_screen_mode(ScreenMode::Mirror, running),
            (SCREEN_MODE, MODE_TABLET) if self.offers_tablet(info) => {
                self.set_screen_mode(ScreenMode::Tablet, running)
            }
            (SCREEN_SIDE, value) if self.screen_mode() == ScreenMode::Second => {
                if let Some(side) = side_of(value) {
                    self.put_ipad(side);
                }
            }
            (SCREEN_TURN, value) if self.screen_can_turn() => {
                let orientation = if value == TURN_UPRIGHT {
                    Orientation::Portrait
                } else {
                    Orientation::Landscape
                };
                // Also once more, if Windows left the screen as it was.
                let set = self.settings_vdd_orientation;
                if orientation != set || orientation != self.stands() {
                    self.set_vdd_orientation(orientation);
                }
            }
            (SCREEN_TEXT, value) if self.second_screen_shapes() => {
                let menu = crate::capture::vdd_resolution_menu(&shared);
                if menu.and_then(|menu| menu.text_sizes()).is_some() {
                    self.asks.resizing = Some(Instant::now());
                    let text = TextSize::ALL[usize::from(value) - 1];
                    crate::capture::pick_text_size(&shared, text);
                }
            }
            (SCREEN_FIT, value) => self.set_fills(info.device_id, value == FIT_FILL),
            _ => {}
        }
    }

    pub(super) fn screen_state(&mut self, info: &ClientInfo) -> ScreenState {
        let shared = self.control.shared.clone();
        let chosen = self.screen_mode();
        let failed = chosen == ScreenMode::Second && self.second_screen_problem().is_some();
        let restarting = self.asks.restarting();
        let on = self.second_screen_on();
        // A Mac adds it once it shares its screen: not while it is locked,
        // say. The heartbeats tell the iPad about that.
        let waits = self.platform == Platform::Mac && shared.capture_block.lock().is_some();
        let coming = chosen == ScreenMode::Second && !failed && !on && !waits;
        let mut state = ScreenState {
            can: 1 << SCREEN_MODE,
            modes: 1 << MODE_SECOND_SCREEN
                | 1 << MODE_MIRROR
                | u8::from(self.offers_tablet(info)) << MODE_TABLET,
            // The iPad gets the mirror while the second screen fails.
            mode: match chosen {
                ScreenMode::Second if !failed => MODE_SECOND_SCREEN,
                ScreenMode::Second | ScreenMode::Mirror => MODE_MIRROR,
                ScreenMode::Tablet => MODE_TABLET,
            },
            fit: match self.fills(info.device_id) {
                Some(true) => FIT_FILL,
                Some(false) => FIT_WHOLE_PICTURE,
                None => 0,
            },
            sound: if shared.computer_plays_too.load(Ordering::SeqCst) {
                SOUND_ON_BOTH
            } else {
                SOUND_ONLY_HERE
            },
            ..Default::default()
        };
        if chosen != ScreenMode::Tablet && shared.audio_enabled.load(Ordering::SeqCst) {
            state.can |= 1 << SCREEN_SOUND;
        }
        if restarting || coming {
            state.busy |= 1 << SCREEN_MODE;
        }
        if state.mode == MODE_MIRROR {
            state.can |= 1 << SCREEN_FIT;
        }
        if state.mode != MODE_SECOND_SCREEN {
            return state;
        }
        state.side = side_shown(&shared, info.device_id);
        if on {
            state.can |= 1 << SCREEN_SIDE;
        }
        if shared.desk.asked().is_some() {
            state.busy |= 1 << SCREEN_SIDE;
        }
        if !self.second_screen_shapes() {
            return state;
        }
        if self.screen_can_turn() {
            state.can |= 1 << SCREEN_TURN;
            // Read first: how the screen stands is known by the time this ends.
            let settling = crate::capture::second_screen::settling(&shared);
            let stands = self.stands();
            state.turn = match stands {
                Orientation::Landscape => TURN_SIDEWAYS,
                Orientation::Portrait => TURN_UPRIGHT,
            };
            // The setting changes at once, the screen doesn't, or not at all:
            // Windows can refuse, or the turn is undone for the PC's own screens.
            self.asks.turning = self.asks.turning.filter(|since| {
                since.elapsed() < TURNED_BY
                    && (coming || settling && stands != self.settings_vdd_orientation)
            });
            if self.asks.turning.is_some() {
                state.busy |= 1 << SCREEN_TURN;
            }
        }
        let menu = crate::capture::vdd_resolution_menu(&shared);
        if let Some(menu) = menu.filter(|menu| menu.text_sizes().is_some()) {
            state.can |= 1 << SCREEN_TEXT;
            state.text = menu.text.map_or(0, |text| text as u8 + 1);
            if menu.current == menu.saved
                && menu.saved_text.is_none_or(|text| menu.text == Some(text))
            {
                self.asks.resizing = None;
            } else if self
                .asks
                .resizing
                .is_some_and(|since| since.elapsed() < RESIZED_BY)
            {
                state.busy |= 1 << SCREEN_TEXT;
            }
        }
        state
    }

    /// The second screen is there.
    fn second_screen_on(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.platform == Platform::Mac {
            let status = self.control.shared.mac_second_screen.lock();
            return matches!(*status, SecondScreenStatus::Active(_));
        }
        *self.control.shared.vdd_status.lock() == VddStatus::Active
    }

    /// Puts the iPad on this side of the desk.
    pub(super) fn put_ipad(&self, side: Side) {
        let shared = &self.control.shared;
        match self.platform {
            Platform::Windows => crate::capture::second_screen::put_ipad(shared, side),
            Platform::Linux => shared.desk.ask(side),
            Platform::Mac => {
                #[cfg(target_os = "macos")]
                crate::capture::put_device(shared, side);
            }
        }
    }

    /// A tablet sends its strokes to the PC: only an iPad that may.
    fn offers_tablet(&self, info: &ClientInfo) -> bool {
        #[cfg(target_os = "linux")]
        if self
            .control
            .shared
            .linux
            .as_ref()
            .is_some_and(|linux| !linux.input.tablet_allowed())
        {
            return false;
        }
        let needs = FEATURE_TABLET | FEATURE_WANTS_INPUT;
        self.platform != Platform::Mac && info.feature_caps & needs == needs
    }

    /// How the second screen stands in Windows, or will once it is on.
    fn stands(&self) -> Orientation {
        let live = self.control.shared.vdd_live.lock().size;
        match live.filter(|_| self.second_screen_on()) {
            Some((width, height)) if width < height => Orientation::Portrait,
            Some(_) => Orientation::Landscape,
            None => self.settings_vdd_orientation,
        }
    }

    /// Turning and text size belong to a second screen in the iPad's own
    /// shape, which it always has on a Mac.
    pub(super) fn second_screen_shapes(&self) -> bool {
        (self.platform == Platform::Mac || self.settings_vdd_match)
            && self.screen_mode() == ScreenMode::Second
            && self.second_screen_problem().is_none()
    }

    /// On a Mac it always lies on its side.
    fn screen_can_turn(&self) -> bool {
        self.platform != Platform::Mac && self.second_screen_shapes()
    }

    /// Whether this iPad fills its screen in Mirror. `None` until someone
    /// chose for it.
    pub(super) fn fills(&self, ipad: u64) -> Option<bool> {
        let fit = self.ipad_fit.iter().find(|fit| fit.ipad == ipad)?;
        Some(fit.fill)
    }

    pub(super) fn set_fills(&mut self, ipad: u64, fill: bool) {
        if self.fills(ipad) == Some(fill) {
            return;
        }
        info!(fill, "The iPad's Fill in Mirror changed");
        self.ipad_fit.retain(|fit| fit.ipad != ipad);
        self.ipad_fit.push(IpadFit { ipad, fill });
        self.settings_dirty_at = Some(Instant::now());
    }
}

/// Where the desk has this iPad.
pub(super) fn side_shown(shared: &crate::control::SharedControl, ipad: u64) -> u8 {
    if shared.desk.between() {
        SIDE_BETWEEN
    } else {
        side_number(shared.desk.side(ipad))
    }
}

pub(super) fn side_number(side: Side) -> u8 {
    match side {
        Side::Left => SIDE_LEFT,
        Side::Right => SIDE_RIGHT,
        Side::Above => SIDE_ABOVE,
        Side::Below => SIDE_BELOW,
    }
}

fn side_of(value: u8) -> Option<Side> {
    Some(match value {
        SIDE_LEFT => Side::Left,
        SIDE_RIGHT => Side::Right,
        SIDE_ABOVE => Side::Above,
        SIDE_BELOW => Side::Below,
        _ => return None,
    })
}
