//! SendInput can accept the move but refuse the button edge after it. Retry
//! only the unwritten suffix. If it still refuses, keep only releases, one
//! per control, for the next input tick. Never replay an old press.

use super::{button_edge, Injection};

pub(crate) fn submit<T>(batch: &[T], mut send: impl FnMut(&[T]) -> usize) -> usize {
    let mut sent = 0;
    for _ in 0..2 {
        if sent == batch.len() {
            break;
        }
        sent += send(&batch[sent..]).min(batch.len() - sent);
    }
    sent
}

/// The device and the deck have separate input threads. A shortcut's
/// modifier check, press and release must all be on the same side of a
/// device key edge. The OS key state can still lag a successful SendInput.
#[cfg(windows)]
pub(crate) static KEYBOARD: parking_lot::Mutex<Keyboard> = parking_lot::Mutex::new(Keyboard {
    held: [false; 6],
    owed: Vec::new(),
});

#[derive(Default)]
pub(crate) struct Keyboard {
    /// Windows VK_LSHIFT through VK_RMENU, left and right for each.
    held: [bool; 6],
    /// Releases the deck still owes Windows, in order.
    pub(crate) owed: Vec<u16>,
}

impl Keyboard {
    pub(crate) fn held(&self, key: u16) -> bool {
        key.checked_sub(0xa0)
            .and_then(|n| self.held.get(usize::from(n)))
            .copied()
            .unwrap_or(false)
    }

    /// Only keys the device actually sent. A new press of the very same
    /// modifier owns its release, even if the deck once owed one.
    pub(crate) fn record(&mut self, sent: &[Injection]) {
        for &input in sent {
            let (scan, extended, down) = match input {
                Injection::KeyDown { scan, extended } => (scan, extended, true),
                Injection::KeyUp { scan, extended } => (scan, extended, false),
                _ => continue,
            };
            let side = match (scan, extended) {
                (0x2a, false) => 0,
                (0x36, false) => 1,
                (0x1d, right) => 2 + u16::from(right),
                (0x38, right) => 4 + u16::from(right),
                _ => continue,
            };
            self.held[usize::from(side)] = down;
            self.owed.retain(|&key| {
                let generic_left = side.is_multiple_of(2) && key == 0x10 + side / 2;
                !generic_left && key != 0xa0 + side
            });
        }
    }
}

#[derive(Default, Debug)]
pub(super) struct Releases(Vec<Injection>);

impl Releases {
    pub(super) fn waiting(&self) -> bool {
        !self.0.is_empty()
    }

    pub(super) fn retry(&mut self, send: impl FnOnce(&[Injection]) -> usize) {
        if self.waiting() {
            let sent = send(&self.0);
            self.0.drain(..sent);
        }
    }

    /// A successful subsequent press supersedes any release still owed
    /// for that control. A refused press must not erase it.
    pub(super) fn note(&mut self, batch: &[Injection], sent: usize) {
        if sent == batch.len() && !self.waiting() {
            return;
        }
        for (i, &event) in batch.iter().enumerate() {
            let Some((control, down)) = edge(event) else {
                continue;
            };
            // Its press was refused with it, so nothing went down. A release
            // alone would still open a menu, long after the click failed.
            let never_down = i >= sent
                && !down
                && batch[sent..i]
                    .iter()
                    .any(|press| edge(*press).is_some_and(|(c, down)| down && c == control));
            if never_down {
                continue;
            }
            if i < sent || !down {
                self.0
                    .retain(|old| edge(*old).is_none_or(|(c, _)| c != control));
            }
            if i >= sent && !down {
                self.0.push(event);
            }
        }
    }
}

#[derive(PartialEq)]
enum Control {
    Key(u16, bool),
    Button(u8),
}

fn edge(event: Injection) -> Option<(Control, bool)> {
    match event {
        Injection::KeyDown { scan, extended } => Some((Control::Key(scan, extended), true)),
        Injection::KeyUp { scan, extended } => Some((Control::Key(scan, extended), false)),
        _ => button_edge(&event).map(|(button, down)| (Control::Button(button), down)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deck_sees_only_modifiers_already_delivered_by_the_device() {
        for (key, usage) in [
            (0xa0u16, 0xe1u16),
            (0xa1, 0xe5),
            (0xa2, 0xe0),
            (0xa3, 0xe4),
            (0xa4, 0xe2),
            (0xa5, 0xe6),
        ] {
            let (scan, extended) = crate::input::hid_to_scancode(usage).unwrap();
            let down = Injection::KeyDown { scan, extended };
            let up = Injection::KeyUp { scan, extended };
            let generic = 0x10 + (key - 0xa0) / 2;
            let mut keys = Keyboard {
                owed: vec![key, generic],
                ..Default::default()
            };
            keys.record(&[down][..0]);
            assert!(!keys.held(key));
            keys.record(&[down]);
            assert!(keys.held(key));
            assert!(!keys.held(key ^ 1));
            assert_eq!(keys.owed.contains(&generic), !key.is_multiple_of(2));
            assert!(!keys.owed.contains(&key));
            keys.record(&[up]);
            assert!(!keys.held(key));
        }
    }

    #[test]
    fn a_short_write_does_not_repeat_the_pointer_move() {
        let edge = Injection::MiddleUp { x: 6, y: 8 };
        let batch = [Injection::MoveAbs { x: 6, y: 8 }, edge];
        let mut calls = Vec::new();
        let n = submit(&batch, |rest| {
            calls.push(rest.to_vec());
            1
        });
        assert_eq!(calls, [batch.to_vec(), vec![edge]]);
        assert_eq!(n, 2);
    }

    #[test]
    fn a_refused_click_owes_no_release_and_half_a_click_owes_one() {
        let (x, y) = (6, 8);
        let up = Injection::RightUp { x, y };
        let click = [
            Injection::MoveAbs { x, y },
            Injection::RightDown { x, y },
            up,
        ];
        for (sent, owed) in [(0, false), (1, false), (2, true), (3, false)] {
            let mut releases = Releases::default();
            releases.note(&click, sent);
            assert_eq!(releases.waiting(), owed, "{sent} sent");
        }
        // One owed from before stays owed: that press did land.
        let mut releases = Releases::default();
        releases.note(&[up], 0);
        releases.note(&click, 1);
        releases.retry(|owed| {
            assert_eq!(owed, &[up]);
            1
        });
        assert!(!releases.waiting());
    }

    #[test]
    fn only_the_missing_releases_survive_refusal_and_a_new_press_wins() {
        let up = Injection::MiddleUp { x: 6, y: 8 };
        let down = Injection::MiddleDown { x: 31, y: 9 };
        let mut releases = Releases::default();
        let mut batch = vec![Injection::MoveAbs { x: 6, y: 8 }, up];
        for scan in [0x1d, 0x2a, 0x39] {
            batch.push(Injection::KeyUp {
                scan,
                extended: false,
            });
        }
        let mut attempt = 0;
        let sent = submit(&batch, |_| {
            attempt += 1;
            usize::from(attempt == 1)
        });
        assert_eq!(attempt, 2);
        for _ in 0..100 {
            releases.note(&batch, sent);
        }
        releases.retry(|v| {
            assert_eq!(v, &batch[1..]);
            2
        });
        releases.note(&[down, up], 1);
        releases.note(&[down], 0);
        releases.retry(|v| {
            assert_eq!(v, &[batch[3], batch[4], up]);
            0
        });
        releases.note(&[down], 1);
        releases.retry(|v| {
            assert_eq!(v, &[batch[3], batch[4]]);
            v.len()
        });
        assert!(!releases.waiting());
    }
}
