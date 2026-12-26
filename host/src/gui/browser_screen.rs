//! A browser borrows the running display. Settings written during its visit
//! (including by an unrelated change on the PC) keep the PC's own choices.
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::{AnalyzerApp, ClientSnapshot, Platform};
use crate::control::CaptureTarget;
use crate::transport::session::ClientInfo;
use crate::vdd_settings::Orientation;
use eternal_wire::v2::control::{Wish, FEATURE_WANTS_INPUT, MODE_TABLET, SCREEN_MODE, SCREEN_TURN};

#[derive(Default)]
pub(super) struct BrowserScreen {
    session: u32,
    device: u64,
    pub(super) display: Option<(String, bool)>,
    pub(super) orientation: Option<Orientation>,
    pub(super) applying: bool,
    handshake: Option<Instant>,
}

impl BrowserScreen {
    fn continues(&mut self, client: &ClientSnapshot) -> bool {
        // Switching to or from the tablet requires another handshake. Only
        // the same browser with control can finish that switch.
        if client.session_id.is_none() {
            return self
                .handshake
                .is_some_and(|at| at.elapsed() < Duration::from_secs(12));
        }
        if !client.on_browser()
            || !client.info.as_ref().is_some_and(|info| {
                info.device_id == self.device && info.feature_caps & FEATURE_WANTS_INPUT != 0
            })
        {
            return false;
        }
        if client.session_id == Some(self.session) {
            return true;
        }
        if self.handshake.take().is_none() {
            return false;
        }
        self.session = client.session_id.unwrap();
        true
    }
}

impl AnalyzerApp {
    pub(super) fn browser_wish(&mut self, session: u32, wish: Wish, info: &ClientInfo) {
        if self.platform != Platform::Windows || info.feature_caps & FEATURE_WANTS_INPUT == 0 {
            return;
        }
        let tablet = self.tablet_mode();
        let screen = &mut self.asks.browser;
        match wish.kind {
            SCREEN_MODE => {
                screen
                    .display
                    .get_or_insert_with(|| (self.settings_capture_display.clone(), tablet));
                if tablet != (wish.value == MODE_TABLET) {
                    screen.handshake = Some(Instant::now());
                }
            }
            SCREEN_TURN => {
                screen
                    .orientation
                    .get_or_insert(self.settings_vdd_orientation);
            }
            _ => return,
        }
        screen.session = session;
        screen.device = info.device_id;
        screen.applying = true;
        self.carry_out(wish, info);
        self.asks.browser.applying = false;
    }

    pub(super) fn finish_browser_screen(&mut self, client: &ClientSnapshot) {
        let screen = &mut self.asks.browser;
        if (screen.display.is_none() && screen.orientation.is_none()) || screen.continues(client) {
            return;
        }
        let old = std::mem::take(screen);
        let shared = &self.control.shared;
        if let Some(orientation) = old.orientation {
            self.settings_vdd_orientation = orientation;
            *shared.vdd_orientation.lock() = orientation;
        }
        if let Some((display, tablet)) = old.display {
            if display != self.settings_capture_display || tablet != self.tablet_mode() {
                *shared.capture_target.lock() = CaptureTarget::from_setting(Some(&display));
                self.settings_capture_display = display;
                shared.tablet_requested.store(tablet, Ordering::SeqCst);
                let running = crate::stats::PIPELINE_STATS.lock().pipeline_running;
                self.apply_display(running);
                return;
            }
        }
        if old.orientation.is_some() && self.second_screen_turns() {
            crate::capture::second_screen::settle_again(shared);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::link::PeerId;

    fn browser(id: u32) -> ClientSnapshot {
        ClientSnapshot {
            session_id: Some(id),
            peer: Some(PeerId::browser(id)),
            info: Some(ClientInfo {
                device_name: String::new(),
                device_id: 7,
                screen_px: (1200, 800),
                screen_pt: (600, 400),
                refresh_hz: 60,
                preferred_fps: 0,
                decoder_caps: 0,
                feature_caps: FEATURE_WANTS_INPUT,
                connected_at: Instant::now(),
            }),
            report: None,
            capture_block: None,
            permission: None,
        }
    }

    #[test]
    fn only_a_tablet_switch_bridges_two_browser_sessions() {
        let mut screen = BrowserScreen {
            session: 1,
            device: 7,
            ..Default::default()
        };
        assert!(screen.continues(&browser(1)));
        assert!(!screen.continues(&browser(2)));
        screen.handshake = Some(Instant::now());
        let mut waiting = browser(1);
        waiting.session_id = None;
        assert!(screen.continues(&waiting));
        let mut ipad = browser(2);
        ipad.peer = Some(PeerId::usb(2));
        assert!(!screen.continues(&ipad));
        let mut watching = browser(2);
        watching.info.as_mut().unwrap().feature_caps = 0;
        assert!(!screen.continues(&watching));
        assert!(screen.continues(&browser(2)));
        assert!(!screen.continues(&waiting));
    }
}
