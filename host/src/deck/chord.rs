//! Keys pressed together on Windows while somebody holds some of them already:
//! a key of the device that waits for the next one, a keyboard's Ctrl.
//!
//! Windows knows each key only as down or up, whoever pressed it. Letting one
//! go that somebody else holds takes it from them, and their next shortcut
//! types a letter. So only what is missing goes down, and only that comes up.

use super::keys::Mod;

/// Windows' numbers for them. The first three stand for either side, and are
/// the left one when they are sent.
const SHIFT: u16 = 0x10;
const CONTROL: u16 = 0x11;
const ALT: u16 = 0x12;
const LEFT_CONTROL: u16 = 0xA2;
const RIGHT_ALT: u16 = 0xA5;

/// A key, and whether it goes down.
pub(super) type Edge = (u16, bool);

/// The left and the right one.
fn sides(key: u16) -> [u16; 2] {
    match key {
        SHIFT => [0xA0, 0xA1],
        CONTROL => [LEFT_CONTROL, 0xA3],
        _ => [0xA4, RIGHT_ALT],
    }
}

/// What has to go down before the key itself: `mods`, Shift and AltGr if its
/// character needs them, without those that are `down` on either side.
pub(super) fn missing(
    mods: &[Mod],
    shift: bool,
    alt_gr: bool,
    down: impl Fn(u16) -> bool,
) -> Vec<u16> {
    let held = |key| sides(key).into_iter().any(&down);
    let wanted = mods.iter().filter_map(|held| match held {
        Mod::Ctrl => Some(CONTROL),
        Mod::Alt => Some(ALT),
        Mod::Shift => Some(SHIFT),
        Mod::Cmd => None,
    });
    let shift = (shift && !mods.contains(&Mod::Shift)).then_some(SHIFT);
    let mut missing: Vec<_> = wanted.chain(shift).filter(|key| !held(*key)).collect();
    if alt_gr {
        // Ctrl + left Alt types the same character. Keep the two releases
        // independent even if the device takes over Ctrl during a retry.
        missing.extend_from_slice(match (held(CONTROL), held(ALT)) {
            (false, false) => &[LEFT_CONTROL, ALT],
            (true, false) => &[ALT],
            (false, true) => &[LEFT_CONTROL],
            (true, true) => &[],
        });
    }
    missing
}

/// Presses `modifiers` and `key` in their order and lets them go in the other,
/// all in one go, so that nothing else gets between them. `send` says how many
/// it took. Returns whether the key went down, and what is still down because
/// Windows took no more.
pub(super) fn press(
    modifiers: &[u16],
    key: u16,
    mut send: impl FnMut(&[Edge]) -> usize,
) -> (bool, Vec<u16>) {
    let keys = [modifiers, &[key]].concat();
    let down = keys.iter().map(|key| (*key, true));
    let up = keys.iter().rev().map(|key| (*key, false));
    let edges: Vec<Edge> = down.chain(up).collect();
    let sent = crate::input::send_input::submit(&edges, &mut send);
    let went_down = sent.min(keys.len());
    let came_up = sent - went_down;
    // The last ones down come up first.
    let mut owed: Vec<_> = keys[..went_down.min(keys.len() - came_up)].into();
    owed.reverse();
    let_go(&mut owed, send);
    (sent >= keys.len(), owed)
}

/// Lets go of what is `owed`, as far as Windows takes it.
pub(super) fn let_go(owed: &mut Vec<u16>, mut send: impl FnMut(&[Edge]) -> usize) {
    if !owed.is_empty() {
        let up: Vec<Edge> = owed.iter().map(|key| (*key, false)).collect();
        owed.drain(..send(&up).min(up.len()));
    }
}

/// A shortcut can be the last thing the user does before closing the
/// menu. Finish its releases on the shortcut worker even when the deck
/// goes to sleep. Give the input thread the keyboard between attempts.
/// Re-read what is owed each time in case a device key took over.
pub(super) fn retry_releases(
    keyboard: &parking_lot::Mutex<crate::input::send_input::Keyboard>,
    mut send: impl FnMut(&[Edge]) -> usize,
    mut wait: impl FnMut(std::time::Duration),
) {
    // At most half a second on a persistent refusal. Further attempts
    // come with a fresh look or press, as before.
    for ms in [8, 16, 32, 64, 128, 250] {
        wait(std::time::Duration::from_millis(ms));
        let mut state = keyboard.lock();
        let_go(&mut state.owed, &mut send);
        if state.owed.is_empty() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const Z: u16 = 0x5A;
    const EIGHT: u16 = 0x38;
    const MODIFIERS: [u16; 6] = [0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5];

    /// What Windows keeps of the keys, and each other key with what was held.
    #[derive(Default)]
    struct Windows {
        down: BTreeSet<u16>,
        typed: Vec<(u16, BTreeSet<u16>)>,
        /// How many keys it takes of each call. All, once this is over.
        takes: Vec<usize>,
        calls: usize,
    }

    impl Windows {
        fn holding(keys: &[u16]) -> Self {
            Self {
                down: keys.iter().copied().collect(),
                ..Self::default()
            }
        }

        fn send(&mut self, edges: &[Edge]) -> usize {
            let takes = self.takes.get(self.calls).copied().unwrap_or(usize::MAX);
            self.calls += 1;
            let takes = takes.min(edges.len());
            for &(key, down) in &edges[..takes] {
                let side = if (SHIFT..=ALT).contains(&key) {
                    sides(key)[0]
                } else {
                    key
                };
                if down && !MODIFIERS.contains(&side) {
                    self.typed.push((side, self.down.clone()));
                }
                // As with a German keyboard: the right Alt is AltGr.
                let with = (side == RIGHT_ALT).then_some(LEFT_CONTROL);
                for side in [side].into_iter().chain(with) {
                    if down {
                        self.down.insert(side);
                    } else {
                        self.down.remove(&side);
                    }
                }
            }
            takes
        }

        fn press(&mut self, mods: &[Mod], alt_gr: bool, key: u16) -> (bool, Vec<u16>) {
            let missing = missing(mods, false, alt_gr, |key| self.down.contains(&key));
            press(&missing, key, |edges| self.send(edges))
        }

        fn has(&self, key: u16) -> bool {
            sides(key).iter().any(|side| self.down.contains(side))
        }
    }

    /// Every way to hold some of the six.
    fn everything_held() -> impl Iterator<Item = Vec<u16>> {
        (0..64).map(|held| {
            let keys = MODIFIERS.into_iter().enumerate();
            let keys = keys.filter(|(bit, _)| held & (1 << bit) != 0);
            keys.map(|(_, key)| key).collect()
        })
    }

    /// The Undo of the Pencil's menu took the Ctrl of a keyboard with it, and
    /// the Ctrl + C after it typed a c.
    #[test]
    fn undo_leaves_a_held_ctrl_to_whoever_holds_it() {
        for side in sides(CONTROL) {
            let mut windows = Windows::holding(&[side]);
            for _ in 0..2 {
                assert_eq!(windows.press(&[Mod::Ctrl], false, Z), (true, vec![]));
                assert_eq!(windows.down, BTreeSet::from([side]), "{side:#x}");
            }
            let with_ctrl = (Z, BTreeSet::from([side]));
            assert_eq!(windows.typed, [with_ctrl.clone(), with_ctrl]);
        }
    }

    #[test]
    fn a_shortcut_has_its_keys_and_leaves_all_others_as_they_were() {
        let shortcuts: [&[Mod]; 5] = [
            &[],
            &[Mod::Ctrl],
            &[Mod::Alt],
            &[Mod::Ctrl, Mod::Shift],
            &[Mod::Ctrl, Mod::Alt, Mod::Shift],
        ];
        for held in everything_held() {
            for mods in shortcuts {
                let mut windows = Windows::holding(&held);
                let before = windows.down.clone();
                assert_eq!(windows.press(mods, false, Z), (true, vec![]));
                assert_eq!(windows.down, before, "{mods:?} with {held:x?}");
                assert_eq!(windows.typed.len(), 1);
                windows.down = windows.typed.remove(0).1;
                for (held, key) in [(Mod::Ctrl, CONTROL), (Mod::Alt, ALT), (Mod::Shift, SHIFT)] {
                    assert!(!mods.contains(&held) || windows.has(key), "{mods:?}");
                }
            }
        }
    }

    /// A [ on a German keyboard. The right Alt takes the left Ctrl along.
    #[test]
    fn alt_gr_takes_nobodys_ctrl_along() {
        for held in everything_held() {
            // Windows holds both for whoever holds AltGr.
            if held.contains(&RIGHT_ALT) && !held.contains(&LEFT_CONTROL) {
                continue;
            }
            let mut windows = Windows::holding(&held);
            let before = windows.down.clone();
            assert_eq!(windows.press(&[], true, EIGHT), (true, vec![]));
            assert_eq!(windows.down, before, "{held:x?}");
            windows.down = windows.typed.remove(0).1;
            assert!(windows.has(CONTROL) && windows.has(ALT), "{held:x?}");
        }
        assert_eq!(
            missing(&[], true, true, |_| false),
            [SHIFT, LEFT_CONTROL, ALT]
        );
    }

    #[test]
    fn an_alt_gr_retry_leaves_the_devices_new_ctrl_down() {
        use crate::input::{send_input::Keyboard, Injection};
        let mut windows = Windows {
            // Ctrl, Alt and the 8 were taken. Neither modifier came up.
            takes: vec![4, 0, 0],
            ..Default::default()
        };
        let (done, owed) = windows.press(&[], true, EIGHT);
        assert!(done && owed.len() == 2);
        let keys = parking_lot::Mutex::new(Keyboard::default());
        keys.lock().owed = owed;
        retry_releases(
            &keys,
            |batch| windows.send(batch),
            |_| {
                keys.lock().record(&[Injection::KeyDown {
                    scan: 0x1d,
                    extended: false,
                }]);
            },
        );
        assert_eq!(windows.typed.len(), 1);
        assert_eq!(windows.down, BTreeSet::from([LEFT_CONTROL]));
        let state = keys.lock();
        assert!(state.held(LEFT_CONTROL) && state.owed.is_empty());
    }

    #[test]
    fn shift_is_pressed_once_for_the_shortcut_and_its_character() {
        for mods in [&[][..], &[Mod::Shift]] {
            assert_eq!(missing(mods, true, false, |_| false), [SHIFT]);
            for side in sides(SHIFT) {
                assert!(missing(mods, true, false, |key| key == side).is_empty());
            }
        }
    }

    /// However little Windows takes at a time: the key goes down once or not
    /// at all, and nothing of the shortcut stays down for good.
    #[test]
    fn what_windows_refuses_leaves_nothing_down() {
        for held in [&[][..], &[0xA3], &[0xA1]] {
            for takes in 0..7 * 7 * 7 {
                let mut windows = Windows::holding(held);
                let before = windows.down.clone();
                windows.takes = vec![takes % 7, takes / 7 % 7, takes / 49];
                let (done, mut owed) = windows.press(&[Mod::Ctrl, Mod::Shift], false, Z);
                assert_eq!(windows.typed.len(), usize::from(done), "{takes}");
                let mut ours = windows.down.clone();
                ours.retain(|key| !before.contains(key));
                assert_eq!(ours.len(), owed.len(), "{takes}: {owed:x?}");
                let_go(&mut owed, |edges| windows.send(edges));
                assert!(owed.is_empty());
                assert_eq!(windows.down, before, "{takes}");
            }
        }
    }

    #[test]
    fn closing_the_menu_never_strands_a_shortcuts_ctrl() {
        use crate::input::send_input::Keyboard;
        let keys = parking_lot::Mutex::new(Keyboard::default());
        for takes in [vec![3, 0, 0], vec![3, 0, 0, 0, 0]] {
            let mut windows = Windows {
                takes,
                ..Default::default()
            };
            let (done, owed) = windows.press(&[Mod::Ctrl], false, Z);
            assert!(done);
            assert_eq!(owed, [CONTROL]);
            let delays = windows.takes.len() - 2;
            keys.lock().owed = owed;
            let mut waited = 0;
            retry_releases(
                &keys,
                |batch| windows.send(batch),
                |_| {
                    assert!(
                        keys.try_lock().is_some(),
                        "a relay can deliver keys while we wait"
                    );
                    waited += 1;
                },
            );
            assert_eq!(waited, delays);
            assert!(keys.lock().owed.is_empty() && windows.down.is_empty());
            assert_eq!(windows.typed.len(), 1);
        }
    }

    #[test]
    fn a_device_press_during_a_shortcut_retry_keeps_its_own_release() {
        use crate::input::{send_input::Keyboard, Injection};
        let keys = parking_lot::Mutex::new(Keyboard::default());
        keys.lock().owed.push(CONTROL);
        retry_releases(
            &keys,
            |_| panic!("let go of the device key"),
            |_| {
                keys.lock().record(&[Injection::KeyDown {
                    scan: 0x1d,
                    extended: false,
                }]);
            },
        );
        let state = keys.lock();
        assert!(state.held(LEFT_CONTROL) && state.owed.is_empty());
    }

    #[test]
    fn a_permanent_refusal_leaves_the_release_for_the_next_press() {
        let keys = parking_lot::Mutex::new(crate::input::send_input::Keyboard::default());
        keys.lock().owed.push(CONTROL);
        let mut waited = std::time::Duration::ZERO;
        retry_releases(
            &keys,
            |batch| {
                assert_eq!(batch, &[(CONTROL, false)]);
                0
            },
            |delay| waited += delay,
        );
        assert!(waited.as_millis() > 0 && waited.as_millis() <= 500);
        assert_eq!(keys.lock().owed, [CONTROL]);
    }

    #[test]
    fn a_refused_release_is_owed_until_windows_takes_it() {
        let mut windows = Windows {
            takes: vec![3, 0, 0, 0],
            ..Default::default()
        };
        // Ctrl and Z went down and Z came up again.
        let (done, mut owed) = windows.press(&[Mod::Ctrl], false, Z);
        assert_eq!((done, &owed[..]), (true, &[CONTROL][..]));
        let_go(&mut owed, |edges| windows.send(edges));
        assert_eq!(owed, [CONTROL]);
        let_go(&mut owed, |edges| windows.send(edges));
        assert!(owed.is_empty() && windows.down.is_empty());
    }
}
