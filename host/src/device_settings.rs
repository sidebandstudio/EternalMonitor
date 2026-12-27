//! The connected device's own settings, shown and changed in the window.
//!
//! The device keeps them and is always right: what it says is how they are.
//! A change made here is a wish. It is asked for until the device has read it
//! ([`crate::screen_controls`] is the same the other way round). Only the
//! device can say that it didn't happen. When it leaves first, nobody here
//! knows, and what it says when it is back is how it is.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use eternal_wire::v2::control::{
    newer_wish, DeviceAsk, DeviceSetting, DeviceState, DeviceWish, DEVICE_ALLOWS, DEVICE_NAME,
    DEVICE_SETTINGS_VERSION,
};
use parking_lot::Mutex;

use crate::screen_controls::Asker;

/// A device that is there answers within a moment.
const ANSWERS_WITHIN: Duration = Duration::from_secs(6);
/// It says how it is every second, so one that did lately is there.
const SPEAKS_WITHIN: Duration = Duration::from_millis(2500);

/// A change that the device didn't make: it says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: u8,
    pub value: Vec<u8>,
}

/// What a device said of its settings, and what it was asked since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    /// This computer may change them. If not, there are none here.
    pub allows: bool,
    pub settings: Vec<DeviceSetting>,
    /// What is on its way, by kind, and since when.
    pub wishes: BTreeMap<u8, (Vec<u8>, Instant)>,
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
    /// What the device last said in this session, and when.
    heard: Option<DeviceState>,
    heard_at: Option<Instant>,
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
            // It writes a name its own way, and an empty one is the name it
            // had at first.
            let made = *kind == DEVICE_NAME
                || value_of(&said.settings, *kind).is_some_and(|is| *is == wish.value);
            if !made {
                failures.push(wish.failed(*kind));
            }
            false
        });
        let news = state.heard.as_ref() != Some(&said);
        state.heard = Some(said);
        state.heard_at = Some(Instant::now());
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
        state.give_up_on_the_old();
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

    /// What the device with this session said. `None` until it has.
    pub fn said(&self, session: u32) -> Option<Said> {
        let state = self.state.lock();
        if state.device.map(|device| device.session) != Some(session) {
            return None;
        }
        let heard = state.heard.as_ref()?;
        let allows = heard.flags & DEVICE_ALLOWS != 0;
        let wishes = state.waiting.iter();
        Some(Said {
            allows,
            settings: if allows {
                heard.settings.clone()
            } else {
                Vec::new()
            },
            wishes: wishes
                .map(|(kind, wish)| (*kind, (wish.value.clone(), wish.since)))
                .collect(),
        })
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
        if !self.waiting.is_empty() {
            self.waiting.clear();
            self.wake();
        }
        self.device = device;
        self.heard = None;
        self.heard_at = None;
        self.number = 0;
    }

    /// Asking longer is no use. A device that still speaks hasn't read it.
    /// From a silent one nobody knows.
    fn give_up_on_the_old(&mut self) {
        let speaks = self
            .heard_at
            .is_some_and(|heard| heard.elapsed() < SPEAKS_WITHIN);
        let before = self.waiting.len();
        let Self {
            waiting, failures, ..
        } = self;
        waiting.retain(|kind, wish| {
            let old = wish.since.elapsed() >= ANSWERS_WITHIN;
            if old && speaks {
                failures.push(wish.failed(*kind));
            }
            !old
        });
        if self.waiting.len() != before {
            self.wake();
        }
    }
}

impl Waiting {
    fn failed(&mut self, kind: u8) -> Failure {
        Failure {
            kind,
            value: std::mem::take(&mut self.value),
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

    /// Touch as the device said it last, and as it is asked for.
    fn touch(settings: &DeviceSettings) -> (Option<u8>, Option<u8>) {
        let Some(said) = settings.said(IPAD.session) else {
            return (None, None);
        };
        (
            value_of(&said.settings, DEVICE_TOUCH).map(|value| value[0]),
            said.wishes.get(&DEVICE_TOUCH).map(|(value, _)| value[0]),
        )
    }

    /// Time passes for what is asked, and `silent` since the device spoke.
    fn later(settings: &DeviceSettings, silent: Duration) {
        let mut state = settings.state.lock();
        let ago = |time| Instant::now().checked_sub(time).unwrap();
        for wish in state.waiting.values_mut() {
            wish.since = ago(ANSWERS_WITHIN);
        }
        state.heard_at = Some(ago(silent));
    }

    fn numbers(ask: Option<DeviceAsk>) -> Vec<(u32, u8, u32)> {
        ask.map_or_else(Vec::new, |ask| ask.wishes)
            .into_iter()
            .map(|wish| (wish.number, wish.kind, wish.revision))
            .collect()
    }

    #[test]
    fn a_change_is_asked_for_until_the_device_has_read_it() {
        let settings = DeviceSettings::default();
        assert_eq!(settings.said(IPAD.session), None);
        settings.hear(IPAD, said(0, 4, DEVICE_OFF));
        assert_eq!(numbers(settings.ask(Some(IPAD))), []);

        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        settings.choose(DEVICE_SCREEN_ON, vec![DEVICE_OFF]);
        assert_eq!(touch(&settings), (Some(DEVICE_OFF), Some(DEVICE_ON)));
        let both = [(1, DEVICE_TOUCH, 4), (2, DEVICE_SCREEN_ON, 4)];
        assert_eq!(numbers(settings.ask(Some(IPAD))), both);
        // The device's regular word, sent before it read any of this.
        settings.hear(IPAD, said(0, 4, DEVICE_OFF));
        assert_eq!(touch(&settings), (Some(DEVICE_OFF), Some(DEVICE_ON)));
        assert_eq!(numbers(settings.ask(Some(IPAD))), both);

        settings.hear(IPAD, said(1, 5, DEVICE_ON));
        assert_eq!(
            numbers(settings.ask(Some(IPAD))),
            [(2, DEVICE_SCREEN_ON, 4)]
        );
        assert_eq!(touch(&settings), (Some(DEVICE_ON), None));
        assert_eq!(settings.take_failures(), []);
        // Changed on the device: this side follows.
        settings.hear(IPAD, said(1, 6, DEVICE_OFF));
        assert_eq!(touch(&settings), (Some(DEVICE_OFF), None));
    }

    #[test]
    fn quick_changes_of_one_setting_leave_the_last() {
        let settings = DeviceSettings::default();
        settings.hear(IPAD, said(0, 1, DEVICE_OFF));
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        settings.choose(DEVICE_TOUCH, vec![DEVICE_OFF]);
        assert_eq!(numbers(settings.ask(Some(IPAD))), [(2, DEVICE_TOUCH, 1)]);
        // It read the first only.
        settings.hear(IPAD, said(1, 2, DEVICE_ON));
        assert_eq!(touch(&settings), (Some(DEVICE_ON), Some(DEVICE_OFF)));
        settings.hear(IPAD, said(2, 3, DEVICE_OFF));
        assert_eq!(touch(&settings), (Some(DEVICE_OFF), None));
        assert_eq!(settings.take_failures(), []);
    }

    fn touch_not_on() -> Failure {
        Failure {
            kind: DEVICE_TOUCH,
            value: vec![DEVICE_ON],
        }
    }

    #[test]
    fn what_the_device_keeps_is_a_failure() {
        let settings = DeviceSettings::default();
        settings.hear(IPAD, said(0, 1, DEVICE_OFF));
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        settings.hear(IPAD, said(1, 1, DEVICE_OFF));
        assert_eq!(touch(&settings), (Some(DEVICE_OFF), None));
        assert_eq!(settings.take_failures(), [touch_not_on()]);
        assert_eq!(settings.take_failures(), []);
    }

    /// An empty name is the one the device had at first, and it takes away
    /// what can't be seen.
    #[test]
    fn a_name_the_device_wrote_its_own_way_is_no_failure() {
        for typed in ["", "Desk\u{200b}"] {
            let settings = DeviceSettings::default();
            let named = |handled, name: &str| {
                let mut state = said(handled, handled, DEVICE_OFF);
                state.settings.push(DeviceSetting {
                    kind: DEVICE_NAME,
                    can: true,
                    value: name.into(),
                });
                state
            };
            settings.hear(IPAD, named(0, "Studio"));
            settings.choose(DEVICE_NAME, typed.into());
            assert_eq!(numbers(settings.ask(Some(IPAD))), [(1, DEVICE_NAME, 0)]);
            settings.hear(IPAD, named(1, "Desk"));
            assert_eq!(settings.take_failures(), [], "{typed:?}");
            assert_eq!(numbers(settings.ask(Some(IPAD))), []);
        }
    }

    /// The answer can have been lost on the way, so nothing is claimed.
    #[test]
    fn a_change_ends_with_the_session_it_was_made_in() {
        let settings = DeviceSettings::default();
        settings.hear(IPAD, said(0, 1, DEVICE_OFF));
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
        assert_eq!(numbers(settings.ask(None)), []);
        assert_eq!(settings.said(IPAD.session), None);
        assert_eq!(settings.take_failures(), []);
        // Nobody is there to ask.
        settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);

        // Back again: nothing of before is asked for.
        let again = Asker {
            session: 12,
            after: Some(11),
            ..IPAD
        };
        settings.hear(again, said(0, 1, DEVICE_OFF));
        assert_eq!(numbers(settings.ask(Some(again))), []);
        assert_eq!(settings.said(IPAD.session), None);
        assert!(settings.said(12).unwrap().wishes.is_empty());
    }

    #[test]
    fn a_device_that_never_answers_is_given_up() {
        for (silent, failures) in [
            // It speaks, and says that it hasn't read it.
            (Duration::ZERO, vec![touch_not_on()]),
            // It doesn't. Perhaps it did it.
            (SPEAKS_WITHIN, vec![]),
        ] {
            let settings = DeviceSettings::default();
            settings.hear(IPAD, said(0, 1, DEVICE_OFF));
            settings.choose(DEVICE_TOUCH, vec![DEVICE_ON]);
            later(&settings, silent);
            assert_eq!(numbers(settings.ask(Some(IPAD))), []);
            assert_eq!(touch(&settings), (Some(DEVICE_OFF), None));
            assert_eq!(settings.take_failures(), failures);
        }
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
        let said = settings.said(IPAD.session).unwrap();
        assert!(!said.allows && said.settings.is_empty());
    }
}
