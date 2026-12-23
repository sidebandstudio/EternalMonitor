//! The connected device's own settings, shown and changed in the window.
//!
//! The device keeps them and is always right: what it says is how they are.
//! A change made here is a wish. It shows at once, is asked for until the
//! device has read it, and goes back when the device didn't do it, can't be
//! reached, or left ([`crate::screen_controls`] is the same the other way
//! round).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use eternal_wire::v2::control::{
    newer_wish, DeviceAsk, DeviceSetting, DeviceState, DeviceWish, DEVICE_ALLOWS,
    DEVICE_SETTINGS_VERSION,
};
use parking_lot::Mutex;

use crate::screen_controls::Asker;

/// A device that is there answers within a moment.
const ANSWERS_WITHIN: Duration = Duration::from_secs(6);

/// A change that didn't come about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: u8,
    pub value: Vec<u8>,
    /// What the device has instead, as far as it said.
    pub is: Option<Vec<u8>>,
    pub why: Why,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The device read it, and it is as it was.
    Kept,
    /// It went away, or stopped answering.
    Left,
}

type Wake = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub struct DeviceSettings {
    state: Mutex<State>,
    /// There is something to ask for.
    changed: tokio::sync::Notify,
}

#[derive(Default)]
struct State {
    /// Shows the window what changed.
    wake: Option<Wake>,
    device: Option<Asker>,
    /// What the device last said, in this session.
    heard: Option<DeviceState>,
    number: u32,
    waiting: BTreeMap<u8, Waiting>,
    failures: Vec<Failure>,
}

struct Waiting {
    number: u32,
    revision: u32,
    value: Vec<u8>,
    since: Instant,
}

impl DeviceSettings {
    pub fn attach(&self, wake: impl Fn() + Send + Sync + 'static) {
        self.state.lock().wake = Some(Box::new(wake));
    }

    /// The device said how its settings are.
    pub fn hear(&self, device: Asker, said: DeviceState) {
        let mut state = self.state.lock();
        state.meet(Some(device));
        let State {
            waiting, failures, ..
        } = &mut *state;
        waiting.retain(|kind, wish| {
            if newer_wish(wish.number, said.handled) {
                return true;
            }
            let is = value_of(&said.settings, *kind);
            if is != Some(&wish.value) {
                failures.push(Failure {
                    kind: *kind,
                    value: std::mem::take(&mut wish.value),
                    is: is.cloned(),
                    why: Why::Kept,
                });
            }
            false
        });
        let news = state.heard.as_ref() != Some(&said);
        state.heard = Some(said);
        if news {
            state.wake();
        }
    }

    /// The user of the window wants `kind` to be `value`. Only what the
    /// device offers now.
    pub fn choose(&self, kind: u8, value: Vec<u8>) {
        let mut state = self.state.lock();
        let Some(heard) = &state.heard else { return };
        let Some(now) = heard.settings.iter().find(|setting| setting.kind == kind) else {
            return;
        };
        let waits = state.waiting.get(&kind);
        if !now.can
            || heard.flags & DEVICE_ALLOWS == 0
            || waits.map_or(&now.value, |wish| &wish.value) == &value
        {
            return;
        }
        let revision = heard.revision;
        state.number = state.number.wrapping_add(1);
        let wish = Waiting {
            number: state.number,
            revision,
            value,
            since: Instant::now(),
        };
        state.waiting.insert(kind, wish);
        drop(state);
        self.changed.notify_one();
    }

    /// Everything the device hasn't read yet, to send now. Called several
    /// times a second, which also ends what `device` never answers.
    pub fn ask(&self, device: Option<Asker>) -> Option<DeviceAsk> {
        let mut state = self.state.lock();
        state.meet(device);
        state.give_up(|wish| wish.since.elapsed() >= ANSWERS_WITHIN);
        let mut wishes: Vec<_> = state
            .waiting
            .iter()
            .map(|(kind, wish)| DeviceWish {
                number: wish.number,
                revision: wish.revision,
                kind: *kind,
                value: wish.value.clone(),
            })
            .collect();
        wishes.sort_by_key(|wish| wish.number);
        (!wishes.is_empty()).then_some(DeviceAsk {
            version: DEVICE_SETTINGS_VERSION,
            wishes,
        })
    }

    /// The settings of the device with this session, with what is on its way
    /// already in place. `None` until it has said them, or if this computer
    /// may not change them.
    pub fn shown(&self, session: u32) -> Option<Vec<DeviceSetting>> {
        let state = self.state.lock();
        let heard = state
            .heard
            .as_ref()
            .filter(|heard| heard.flags & DEVICE_ALLOWS != 0)?;
        if state.device.map(|device| device.session) != Some(session) {
            return None;
        }
        let mut settings = heard.settings.clone();
        for setting in &mut settings {
            if let Some(wish) = state.waiting.get(&setting.kind) {
                setting.value.clone_from(&wish.value);
            }
        }
        Some(settings)
    }

    /// What didn't come about since the last call.
    pub fn take_failures(&self) -> Vec<Failure> {
        std::mem::take(&mut self.state.lock().failures)
    }

    pub(crate) async fn changed(&self) {
        self.changed.notified().await;
    }
}

pub fn value_of(settings: &[DeviceSetting], kind: u8) -> Option<&Vec<u8>> {
    settings
        .iter()
        .find(|setting| setting.kind == kind)
        .map(|setting| &setting.value)
}

impl State {
    fn wake(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }

    /// What was asked for belongs to the session it was asked in.
    fn meet(&mut self, device: Option<Asker>) {
        if self.device == device {
            return;
        }
        self.give_up(|_| true);
        self.device = device;
        self.heard = None;
        self.number = 0;
    }

    fn give_up(&mut self, over: impl Fn(&Waiting) -> bool) {
        let before = self.failures.len();
        let said = self.heard.as_ref().map(|heard| &heard.settings[..]);
        self.waiting.retain(|kind, wish| {
            let over = over(wish);
            if over {
                self.failures.push(Failure {
                    kind: *kind,
                    value: std::mem::take(&mut wish.value),
                    is: said.and_then(|said| value_of(said, *kind)).cloned(),
                    why: Why::Left,
                });
            }
            !over
        });
        if self.failures.len() != before {
            self.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eternal_wire::v2::control::{DEVICE_OFF, DEVICE_ON, DEVICE_SCREEN_ON, DEVICE_TOUCH};

    const IPAD: Asker = Asker {
        session: 11,
        device: 7,
        after: None,
    };

    fn said(handled: u32, revision: u32, touch: u8) -> DeviceState {
        DeviceState {
            version: DEVICE_SETTINGS_VERSION,
            flags: DEVICE_ALLOWS,
            handled,
            revision,
            settings: [(DEVICE_TOUCH, touch), (DEVICE_SCREEN_ON, DEVICE_ON)]
                .map(|(kind, value)| DeviceSetting {
                    kind,
                    can: true,
                    value: vec![value],
                })
                .to_vec(),
            ..Default::default()
        }
    }

    fn touch(settings: &DeviceSettings) -> Option<u8> {
        let shown = settings.shown(IPAD.session)?;
        value_of(&shown, DEVICE_TOUCH).map(|value| value[0])
    }

    fn numbers(ask: Option<DeviceAsk>) -> Vec<(u32, u8, u32)> {
        ask.map_or_else(Vec::new, |ask| ask.wishes)
            .into_iter()
            .map(|wish| (wish.number, wish.kind, wish.revision))
            .collect()
    }

    #[test]
    fn a_change_shows_at_once_and_is_asked_for_until_the_device_has_read_it() {
        let settings = DeviceSettings::default();
        assert_eq!(settings.shown(IPAD.session), None);
        settings.hear(IPAD, said(0, 4, DEVICE_OFF));
        assert_eq!(numbers(settings.ask(Some(IPAD))), []);

        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        settings.choose(DEVICE_SCREEN_ON, vec![DEVICE_OFF]);
        assert_eq!(touch(&settings), Some(DEVICE_ON));
        let both = [(1, DEVICE_TOUCH, 4), (2, DEVICE_SCREEN_ON, 4)];
        assert_eq!(numbers(settings.ask(Some(IPAD))), both);
        // The device's regular word, sent before it read any of this.
        settings.hear(IPAD, said(0, 4, DEVICE_OFF));
        assert_eq!(touch(&settings), Some(DEVICE_ON));
        assert_eq!(numbers(settings.ask(Some(IPAD))), both);

        settings.hear(IPAD, said(1, 5, DEVICE_ON));
        assert_eq!(
            numbers(settings.ask(Some(IPAD))),
            [(2, DEVICE_SCREEN_ON, 4)]
        );
        assert_eq!(touch(&settings), Some(DEVICE_ON));
        assert_eq!(settings.take_failures(), []);
        // Changed on the device: this side follows.
        settings.hear(IPAD, said(1, 6, DEVICE_OFF));
        assert_eq!(touch(&settings), Some(DEVICE_OFF));
    }

    #[test]
    fn quick_changes_of_one_setting_leave_the_last() {
        let settings = DeviceSettings::default();
        settings.hear(IPAD, said(0, 1, DEVICE_OFF));
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        settings.choose(DEVICE_TOUCH, vec![DEVICE_OFF]);
        assert_eq!(touch(&settings), Some(DEVICE_OFF));
        assert_eq!(numbers(settings.ask(Some(IPAD))), [(2, DEVICE_TOUCH, 1)]);
        // It read the first only.
        settings.hear(IPAD, said(1, 2, DEVICE_ON));
        assert_eq!(touch(&settings), Some(DEVICE_OFF));
        settings.hear(IPAD, said(2, 3, DEVICE_OFF));
        assert_eq!(settings.take_failures(), []);
    }

    #[test]
    fn what_the_device_keeps_goes_back() {
        let settings = DeviceSettings::default();
        settings.hear(IPAD, said(0, 1, DEVICE_OFF));
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        settings.hear(IPAD, said(1, 1, DEVICE_OFF));
        assert_eq!(touch(&settings), Some(DEVICE_OFF));
        let failure = Failure {
            kind: DEVICE_TOUCH,
            value: vec![DEVICE_ON],
            is: Some(vec![DEVICE_OFF]),
            why: Why::Kept,
        };
        assert_eq!(settings.take_failures(), [failure]);
        assert_eq!(settings.take_failures(), []);
    }

    #[test]
    fn a_change_ends_with_the_session_it_was_made_in() {
        let settings = DeviceSettings::default();
        settings.hear(IPAD, said(0, 1, DEVICE_OFF));
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        assert_eq!(numbers(settings.ask(None)), []);
        assert_eq!(settings.shown(IPAD.session), None);
        let failure = &settings.take_failures()[0];
        assert_eq!(failure.why, Why::Left);
        assert_eq!(failure.is, Some(vec![DEVICE_OFF]));

        // Back again: nothing of before is asked for.
        let again = Asker {
            session: 12,
            after: Some(11),
            ..IPAD
        };
        settings.hear(again, said(0, 1, DEVICE_OFF));
        assert_eq!(numbers(settings.ask(Some(again))), []);
        assert_eq!(settings.shown(IPAD.session), None);
        assert!(settings.shown(12).is_some());
    }

    #[test]
    fn a_silent_device_is_given_up() {
        let settings = DeviceSettings::default();
        settings.hear(IPAD, said(0, 1, DEVICE_OFF));
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        settings
            .state
            .lock()
            .waiting
            .get_mut(&DEVICE_TOUCH)
            .unwrap()
            .since = Instant::now().checked_sub(ANSWERS_WITHIN).unwrap();
        assert_eq!(numbers(settings.ask(Some(IPAD))), []);
        assert_eq!(touch(&settings), Some(DEVICE_OFF));
        assert_eq!(settings.take_failures()[0].why, Why::Left);
    }

    #[test]
    fn nothing_is_asked_that_the_device_does_not_offer() {
        let settings = DeviceSettings::default();
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        let mut state = said(0, 1, DEVICE_OFF);
        state.settings[0].can = false;
        settings.hear(IPAD, state);
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        settings.choose(200, vec![DEVICE_ON]);
        assert_eq!(numbers(settings.ask(Some(IPAD))), []);

        // Not paired: nothing is shown either.
        let mut state = said(0, 2, DEVICE_OFF);
        state.flags = 0;
        settings.hear(IPAD, state);
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        assert_eq!(numbers(settings.ask(Some(IPAD))), []);
        assert_eq!(settings.shown(IPAD.session), None);
    }
}
