//! The quick menu of the Pencil: up to eight actions in a ring around its
//! tip. They lie beside the pages, not on them. What only makes sense there
//! comes from a source of its own, [`BY`]: a brush, a key that would type a
//! letter anywhere else, a right-click where the tip was. Nothing of it can
//! be on a page, and neither the window nor an agent is offered any.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::book::{Button, Refused};
use super::keys::{self, Keyboard, Keys, Mod};
use super::source::{say, Do, Face, Form, Group, Look, Now, Offer, Press, Source, Words};

/// The source, by its name in the file.
pub(super) const BY: &str = "pencil";
pub(super) const FEWEST: usize = 4;
pub(super) const MOST: usize = 8;

/// The pictures only the ring has. The device draws them.
pub(super) const SYMBOLS: [&str; 6] = [
    "redo",
    "brush",
    "eraser",
    "smaller",
    "bigger",
    "right_click",
];

/// Everything this source does by a name.
const ACTIONS: [&str; 7] = [
    "undo",
    "redo",
    "brush",
    "eraser",
    "smaller",
    "bigger",
    "right_click",
];

/// The actions of the ring, clockwise from the top.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Ring {
    pub places: Vec<Button>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// One change to the ring, by whoever holds the device.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Change {
    Add {
        at: usize,
        what: Do,
    },
    /// Another action on this place.
    Set {
        place: u32,
        what: Do,
    },
    Move {
        place: u32,
        at: usize,
    },
    Remove {
        place: u32,
    },
    /// The first six again.
    Reset,
}

fn action(what: &str) -> Do {
    Do::new(BY, what, Value::Null)
}

/// The action a device names, if it is one of them.
pub(super) fn named(what: &str) -> Option<Do> {
    ACTIONS.contains(&what).then(|| action(what))
}

/// A key of one's own: a shortcut as on a page, or one key alone.
pub(super) fn key(keys: &Value) -> Result<Do, Words> {
    keys::checked(keys).or_else(|why| {
        let alone = keys::alone(keys).ok_or(why)?;
        let with = serde_json::to_value(alone).expect("a key is plain data");
        Ok(Do::new(BY, "key", with))
    })
}

/// Whether it can be on the ring. A choice there is one press, so what has
/// several parts or wants a second tap stays on the pages.
pub(super) fn takes(what: &Do) -> bool {
    Form::of(what) == Form::Button
        && !matches!(
            (what.by.as_str(), what.what.as_str()),
            ("obs", "live" | "replay_buffer")
        )
}

impl Ring {
    /// What it starts with. Undo lies on the left and Redo on the right.
    pub fn new(mut number: impl FnMut() -> u32) -> Self {
        let first = ["brush", "redo", "bigger", "eraser", "smaller", "undo"];
        Self {
            places: first.map(|w| Button::new(number(), action(w))).into(),
            rest: Map::new(),
        }
    }

    /// Nothing for what is no ring. The pages beside it are read all the same.
    pub fn read(saved: Value) -> Option<Self> {
        let ring = Self::deserialize(saved).ok()?;
        (FEWEST..=MOST).contains(&ring.places.len()).then_some(ring)
    }

    fn find(&self, place: u32) -> Result<usize, Refused> {
        let mut places = self.places.iter();
        let at = places.position(|button| button.id == place);
        at.ok_or(Refused::Gone)
    }

    /// Makes the change, or leaves everything as it was. Another action gets
    /// another number, so a press meant for the one before reaches nothing.
    pub fn change(
        &mut self,
        change: Change,
        mut number: impl FnMut() -> u32,
    ) -> Result<(), Refused> {
        match change {
            Change::Add { .. } if self.places.len() >= MOST => return Err(Refused::RingFull),
            Change::Add { at, what } => {
                let at = at.min(self.places.len());
                self.places.insert(at, Button::new(number(), what));
            }
            Change::Set { place, what } => {
                let at = self.find(place)?;
                self.places[at] = Button::new(number(), what);
            }
            Change::Move { place, at } => {
                let from = self.find(place)?;
                let button = self.places.remove(from);
                self.places.insert(at.min(self.places.len()), button);
            }
            Change::Remove { place } => {
                let at = self.find(place)?;
                if self.places.len() <= FEWEST {
                    return Err(Refused::RingSmallest);
                }
                self.places.remove(at);
            }
            Change::Reset => self.places = Self::new(number).places,
        }
        Ok(())
    }
}

/// Where the tip was when the menu opened, as in
/// [`InputEvent`](eternal_wire::v2::control::InputEvent). A graphics tablet
/// also names which display that was on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) struct Tip {
    pub x: u16,
    pub y: u16,
    #[serde(default)]
    pub map: u16,
}

/// A right-click, for whoever knows where the picture lies on this computer,
/// and the number of the press it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Click {
    pub session: u32,
    pub n: u32,
    pub tip: Tip,
}

pub(super) fn right_clicks(what: &Do) -> bool {
    what.by == BY && what.what == "right_click"
}

/// What an action is called, its picture and its keys: the ones most drawing
/// programs start with. Those that have others are set to their own keys.
fn drawing(what: &str) -> Option<(Words, &'static str, Keys)> {
    Some(match what {
        "undo" => (say("Undo"), "undo", Keys::main(&[], "Z")),
        "redo" => (say("Redo"), "redo", Keys::main(&[Mod::Shift], "Z")),
        "brush" => (say("Brush"), "brush", Keys::new(&[], "B")),
        "eraser" => (say("Eraser"), "eraser", Keys::new(&[], "E")),
        "smaller" => (say("Smaller brush"), "smaller", Keys::new(&[], "[")),
        "bigger" => (say("Bigger brush"), "bigger", Keys::new(&[], "]")),
        _ => return None,
    })
}

/// The keys of an action of this source.
fn keys_of(what: &Do) -> Option<Keys> {
    if what.what == "key" {
        // Checked again: the file can come from anywhere.
        return keys::alone(&what.with);
    }
    drawing(&what.what).map(|(.., keys)| keys)
}

pub(super) fn does(what: &Do, lang: crate::i18n::Lang) -> Words {
    if right_clicks(what) {
        return say("Right-clicks where the tip was");
    }
    keys_of(what).map_or_else(super::unknown, |keys| keys.does(lang))
}

/// What the ring does with the keyboard. Its right-click only passes through
/// here, for the same reasons not to.
pub(crate) struct Pencil<K>(pub K);

impl<K: Keyboard> Source for Pencil<K> {
    fn offers(&mut self) -> Vec<Group> {
        let offers = ACTIONS.map(action).map(|what| Offer {
            face: self.face(&what),
            what,
        });
        vec![Group {
            id: "drawing",
            name: say("Drawing tools"),
            offers: offers.into(),
            searching: false,
            note: self.0.note(),
        }]
    }

    fn face(&mut self, what: &Do) -> Face {
        let face = match what.what.as_str() {
            "right_click" => Some(Face::new("right_click", say("Right-click"))),
            "key" => keys_of(what).map(|keys| Face::new("keys", keys.name())),
            other => drawing(other).map(|(name, symbol, _)| Face::new(symbol, name)),
        };
        let Some(mut face) = face else {
            return super::unknown_face();
        };
        if let Some(why) = self.0.blocked() {
            face.now = Now::new(Look::Gone, why);
        }
        face
    }

    fn press(&mut self, what: &Do, press: &Press) -> Result<(), Words> {
        if let Some(why) = self.0.blocked() {
            return Err(why);
        }
        if right_clicks(what) {
            return press.click.map(drop).ok_or_else(super::unknown);
        }
        let keys = keys_of(what).ok_or_else(super::unknown)?;
        let done = self.0.press(&keys);
        done.then_some(())
            .ok_or_else(|| say("This keyboard can't press this shortcut."))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn ring() -> (Ring, impl FnMut() -> u32) {
        let mut last = 0;
        let mut number = move || {
            last += 1;
            last
        };
        (Ring::new(&mut number), number)
    }

    fn names(ring: &Ring) -> Vec<&str> {
        let places = ring.places.iter();
        places.map(|place| place.what.what.as_str()).collect()
    }

    #[test]
    fn a_ring_has_four_to_eight_actions() {
        let (mut ring, mut number) = ring();
        for what in ["right_click", "undo"] {
            let what = action(what);
            ring.change(Change::Add { at: 99, what }, &mut number)
                .unwrap();
        }
        let full = ring.clone();
        let what = action("redo");
        let refused = ring.change(Change::Add { at: 0, what }, &mut number);
        assert_eq!(refused, Err(Refused::RingFull));
        assert_eq!(ring, full);
        for left in [7, 6, 5, 4] {
            let place = ring.places[0].id;
            ring.change(Change::Remove { place }, &mut number).unwrap();
            assert_eq!(ring.places.len(), left);
        }
        let place = ring.places[0].id;
        let refused = ring.change(Change::Remove { place }, &mut number);
        assert_eq!(refused, Err(Refused::RingSmallest));
        ring.change(Change::Reset, &mut number).unwrap();
        assert_eq!(
            names(&ring),
            ["brush", "redo", "bigger", "eraser", "smaller", "undo"]
        );
    }

    #[test]
    fn an_action_moves_with_its_number_and_another_gets_its_own() {
        let (mut ring, mut number) = ring();
        let brush = ring.places[0].id;
        let to = |at| Change::Move { place: brush, at };
        ring.change(to(5), &mut number).unwrap();
        assert_eq!(
            names(&ring),
            ["redo", "bigger", "eraser", "smaller", "undo", "brush"]
        );
        assert_eq!(ring.places[5].id, brush);
        let what = action("right_click");
        let set = Change::Set { place: brush, what };
        ring.change(set.clone(), &mut number).unwrap();
        assert_eq!(names(&ring)[5], "right_click");
        assert_ne!(ring.places[5].id, brush);
        assert_eq!(ring.change(set, &mut number), Err(Refused::Gone));
        assert_eq!(ring.change(to(0), &mut number), Err(Refused::Gone));
    }

    #[test]
    fn one_key_alone_is_for_the_ring_only() {
        for (keys, kept) in [
            (json!({"key": "b"}), json!({"mods": [], "key": "B"})),
            (json!({"key": "]"}), json!({"mods": [], "key": "]"})),
            (
                json!({"mods": ["shift"], "key": "x"}),
                json!({"mods": ["shift"], "key": "X"}),
            ),
            (json!({"key": "plus"}), json!({"mods": [], "key": "plus"})),
        ] {
            assert!(keys::checked(&keys).is_err(), "{keys}");
            assert_eq!(key(&keys), Ok(Do::new(BY, "key", kept)));
        }
        // What a page takes is the same action here.
        for keys in [json!({"mods": ["ctrl"], "key": "k"}), json!({"key": "f5"})] {
            assert_eq!(key(&keys), keys::checked(&keys));
        }
    }

    #[test]
    fn the_ring_takes_no_text_and_no_windows_key_either() {
        for keys in [
            json!({"key": "ab"}),
            json!({"key": "a b"}),
            json!({"key": ""}),
            json!({"key": " "}),
            json!({"key": "\n"}),
            json!({"key": ["a", "b"]}),
            json!({"mods": ["win"], "key": "r"}),
            json!([{"key": "a"}, {"key": "b"}]),
            json!("a"),
            json!(null),
        ] {
            assert!(key(&keys).is_err(), "{keys}");
            assert_eq!(keys_of(&Do::new(BY, "key", keys)), None);
        }
        if !cfg!(target_os = "macos") {
            for keys in [
                json!({"mods": ["cmd"], "key": "r"}),
                json!({"mods": ["ctrl"], "key": "esc"}),
                json!({"mods": ["ctrl", "alt"], "key": "delete"}),
            ] {
                assert_eq!(key(&keys), keys::checked(&keys));
                assert!(key(&keys).is_err(), "{keys}");
            }
        }
    }

    #[test]
    fn what_needs_a_second_tap_or_has_parts_is_not_for_the_ring() {
        let plain = |by, what| takes(&Do::new(by, what, Value::Null));
        assert!(plain("music", "play") && plain("obs", "record") && plain(BY, "brush"));
        assert!(!plain("sound", "volume") && !plain("music", "player") && !plain("obs", "live"));
    }

    #[test]
    fn something_else_in_the_file_is_no_ring() {
        for saved in [
            json!(null),
            json!([]),
            json!({"places": 3}),
            json!({"places": [{"id": 1, "do": {"by": "pencil", "what": "undo"}}]}),
        ] {
            assert_eq!(Ring::read(saved), None);
        }
    }
}
