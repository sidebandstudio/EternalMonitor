//! What the connected device asks of the screen (mode, side, rotation, text
//! size, Fill), and what it hears back.
//!
//! The window owns those settings, so a wish from the device waits here until
//! the window's next pass applies it, with the same functions as its own
//! buttons. The window then says how everything is now, and the transport
//! sends that. A change made in the window or in Windows takes the same way
//! back, without a wish.

use std::collections::BTreeMap;

use eternal_wire::v2::control::{
    newer_wish, ScreenAsk, ScreenState, Wish, FIT_FILL, MODE_TABLET, SCREEN_FIT, SCREEN_MODE,
    SCREEN_SIDE, SCREEN_TEXT, SCREEN_TURN, SIDE_BELOW, TEXT_BIGGER, TURN_UPRIGHT,
};
use parking_lot::Mutex;

/// The highest value a wish of `kind` may have. `None` for a kind this
/// version doesn't know.
fn highest(kind: u8) -> Option<u8> {
    Some(match kind {
        SCREEN_MODE => MODE_TABLET,
        SCREEN_SIDE => SIDE_BELOW,
        SCREEN_TURN => TURN_UPRIGHT,
        SCREEN_TEXT => TEXT_BIGGER,
        SCREEN_FIT => FIT_FILL,
        _ => return None,
    })
}

fn known(wish: &Wish) -> bool {
    highest(wish.kind).is_some_and(|highest| (1..=highest).contains(&wish.value))
}

/// Who asks: the session, and the device it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asker {
    pub session: u32,
    pub device: u64,
}

type Wake = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub struct ScreenControls {
    state: Mutex<State>,
    /// Something the device should hear changed.
    changed: tokio::sync::Notify,
}

#[derive(Default)]
struct State {
    /// A window applies the wishes. Without one nothing can be asked.
    has_window: bool,
    /// Wakes that window, once it is there.
    wake: Option<Wake>,
    asker: Option<Asker>,
    /// The newest wish read in that session.
    handled: u32,
    /// The newest wish of each kind that the window has not applied yet.
    waiting: BTreeMap<u8, Wish>,
    /// How the screen is, as the window last said.
    now: Option<ScreenState>,
}

impl ScreenControls {
    /// The app opens a window in a moment. An iPad that connects before it is
    /// there can ask as well: the window's first pass applies its wishes.
    pub fn expect_window(&self) {
        self.state.lock().has_window = true;
    }

    /// The window is there to apply wishes. `wake` makes it look at once.
    pub fn attach(&self, wake: impl Fn() + Send + Sync + 'static) {
        let mut state = self.state.lock();
        state.has_window = true;
        state.wake = Some(Box::new(wake));
    }

    /// Whether a device can ask for anything.
    pub(crate) fn available(&self) -> bool {
        self.state.lock().has_window
    }

    /// The device asks. Only wishes newer than any read before count, and
    /// only the newest of each kind: a doubled, late or unknown one changes
    /// nothing, and quick taps leave one change to make.
    pub fn ask(&self, asker: Asker, ask: &ScreenAsk) {
        let mut state = self.state.lock();
        state.meet(asker);
        let before = state.handled;
        let mut wished = false;
        for wish in &ask.wishes {
            if !newer_wish(wish.number, before) {
                continue;
            }
            if newer_wish(wish.number, state.handled) {
                state.handled = wish.number;
            }
            if !known(wish) {
                tracing::debug!(?wish, "The iPad asked for something this version can't do");
                continue;
            }
            let newest = state
                .waiting
                .get(&wish.kind)
                .is_none_or(|waiting| newer_wish(wish.number, waiting.number));
            if newest {
                tracing::info!(
                    kind = wish.kind,
                    value = wish.value,
                    number = wish.number,
                    "The iPad asked to change the screen"
                );
                state.waiting.insert(wish.kind, *wish);
                wished = true;
            }
        }
        if let Some(wake) = state.wake.as_ref().filter(|_| wished) {
            wake();
        }
    }

    /// The wishes the window has to apply. They stay "on their way" until
    /// [`Self::tell`] says what came of them.
    pub(crate) fn waiting(&self) -> Vec<Wish> {
        self.state.lock().waiting.values().copied().collect()
    }

    /// How the screen is now, with the wishes the window has just `applied`.
    pub(crate) fn tell(&self, now: ScreenState, applied: &[Wish]) {
        let mut state = self.state.lock();
        for wish in applied {
            // A newer one that came meanwhile still waits.
            if state.waiting.get(&wish.kind) == Some(wish) {
                state.waiting.remove(&wish.kind);
            }
        }
        if state.now != Some(now) || !applied.is_empty() {
            state.now = Some(now);
            self.changed.notify_one();
        }
    }

    /// What `asker` hears. `None` until the window has said how things are.
    pub fn for_device(&self, asker: Asker) -> Option<ScreenState> {
        let mut state = self.state.lock();
        state.meet(asker);
        let waiting = state.waiting.keys().fold(0, |bits, kind| bits | 1 << kind);
        state.now.map(|now| ScreenState {
            handled: state.handled,
            busy: now.busy | waiting,
            ..now
        })
    }

    /// Waits until [`Self::for_device`] may have changed.
    pub(crate) async fn changed(&self) {
        self.changed.notified().await;
    }
}

impl State {
    /// Numbers count per session. A change of mode can need a new session:
    /// what the same device asked for before it still waits.
    fn meet(&mut self, asker: Asker) {
        if self.asker == Some(asker) {
            return;
        }
        if self.asker.map(|asker| asker.device) != Some(asker.device) {
            self.waiting.clear();
        }
        // A number from the old session may be higher than any new one.
        for wish in self.waiting.values_mut() {
            wish.number = 0;
        }
        self.asker = Some(asker);
        self.handled = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eternal_wire::v2::control::{
        FIT_WHOLE_PICTURE, MODE_MIRROR, MODE_SECOND_SCREEN, SIDE_LEFT, SIDE_RIGHT,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const IPAD: Asker = Asker {
        session: 11,
        device: 7,
    };

    fn wish(number: u32, kind: u8, value: u8) -> Wish {
        Wish {
            number,
            kind,
            value,
        }
    }

    fn ask(controls: &ScreenControls, asker: Asker, wishes: &[Wish]) {
        controls.ask(
            asker,
            &ScreenAsk {
                wishes: wishes.to_vec(),
            },
        );
    }

    fn now(mode: u8) -> ScreenState {
        ScreenState {
            mode,
            ..Default::default()
        }
    }

    fn controls() -> (ScreenControls, Arc<AtomicUsize>) {
        let controls = ScreenControls::default();
        let woken = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&woken);
        controls.attach(move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        controls.tell(now(MODE_MIRROR), &[]);
        (controls, woken)
    }

    #[test]
    fn the_last_choice_wins_whatever_order_and_however_often_it_arrives() {
        let (controls, woken) = controls();
        let second = wish(1, SCREEN_MODE, MODE_SECOND_SCREEN);
        let mirror = wish(2, SCREEN_MODE, MODE_MIRROR);
        let side = wish(3, SCREEN_SIDE, SIDE_LEFT);
        ask(&controls, IPAD, &[second, mirror, side]);
        ask(&controls, IPAD, &[second]);
        ask(&controls, IPAD, &[second, mirror, side]);
        assert_eq!(controls.waiting(), [mirror, side]);
        assert_eq!(woken.load(Ordering::SeqCst), 1);

        // Applied: the doubled and late ones bring none of it back.
        controls.tell(now(MODE_MIRROR), &[mirror, side]);
        ask(&controls, IPAD, &[second, mirror, side]);
        assert_eq!(controls.waiting(), []);
        assert_eq!(woken.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_wish_is_on_its_way_until_the_window_says_what_came_of_it() {
        let (controls, _) = controls();
        let second = wish(1, SCREEN_MODE, MODE_SECOND_SCREEN);
        ask(&controls, IPAD, &[second]);
        let heard = controls.for_device(IPAD).unwrap();
        assert_eq!(heard.handled, 1);
        assert_eq!(heard.busy, 1 << SCREEN_MODE);
        assert_eq!(heard.mode, MODE_MIRROR, "not true yet");

        // Another tap while the window applies the first.
        let mirror = wish(2, SCREEN_MODE, MODE_MIRROR);
        ask(&controls, IPAD, &[mirror]);
        controls.tell(now(MODE_SECOND_SCREEN), &[second]);
        assert_eq!(controls.waiting(), [mirror]);
        assert_eq!(controls.for_device(IPAD).unwrap().busy, 1 << SCREEN_MODE);
        controls.tell(now(MODE_MIRROR), &[mirror]);
        assert_eq!(controls.for_device(IPAD).unwrap().busy, 0);
    }

    #[test]
    fn what_this_version_cannot_do_is_answered_and_left_alone() {
        let (controls, woken) = controls();
        let odd = [
            wish(1, SCREEN_MODE, 0),
            wish(2, SCREEN_MODE, MODE_TABLET + 1),
            wish(3, SCREEN_FIT, 200),
            wish(4, 0, 1),
            wish(5, 6, 1),
            wish(6, 255, 255),
        ];
        ask(&controls, IPAD, &odd);
        assert_eq!(controls.waiting(), []);
        assert_eq!(woken.load(Ordering::SeqCst), 0);
        let heard = controls.for_device(IPAD).unwrap();
        assert_eq!((heard.handled, heard.busy), (6, 0));
    }

    #[test]
    fn a_new_session_counts_afresh_and_keeps_only_its_own_devices_wishes() {
        let (controls, _) = controls();
        ask(&controls, IPAD, &[wish(900, SCREEN_SIDE, SIDE_LEFT)]);
        let again = Asker {
            session: 12,
            ..IPAD
        };
        let heard = controls.for_device(again).unwrap();
        assert_eq!((heard.handled, heard.busy), (0, 1 << SCREEN_SIDE));
        ask(&controls, again, &[wish(1, SCREEN_SIDE, SIDE_RIGHT)]);
        assert_eq!(controls.waiting(), [wish(1, SCREEN_SIDE, SIDE_RIGHT)]);

        let other = Asker {
            session: 13,
            device: 8,
        };
        assert_eq!(controls.for_device(other).unwrap().busy, 0);
        assert_eq!(controls.waiting(), []);
    }

    #[test]
    fn a_wish_made_before_the_window_opens_waits_for_it() {
        let controls = ScreenControls::default();
        assert!(!controls.available());
        controls.expect_window();
        assert!(controls.available());
        let side = wish(1, SCREEN_SIDE, SIDE_LEFT);
        ask(&controls, IPAD, &[side]);
        assert_eq!(controls.for_device(IPAD), None);
        controls.attach(|| {});
        assert_eq!(controls.waiting(), [side]);
    }

    #[test]
    fn a_change_made_on_the_pc_wakes_the_transport_once() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let (controls, _) = controls();
        let woken = || {
            runtime.block_on(async {
                tokio::time::timeout(std::time::Duration::from_millis(20), controls.changed())
                    .await
                    .is_ok()
            })
        };
        assert!(woken());
        controls.tell(now(MODE_MIRROR), &[]);
        assert!(!woken(), "nothing changed");
        controls.tell(
            ScreenState {
                fit: FIT_WHOLE_PICTURE,
                ..now(MODE_MIRROR)
            },
            &[],
        );
        assert!(woken());
    }
}
