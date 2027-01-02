//! What the device and the computer say about the buttons, inside a
//! [`eternal_wire::v2::talk`]. JSON, one object with one name each; a side
//! skips a name it doesn't know, so either can learn new ones first. A
//! picture is the one message that isn't JSON: a 1, the length of its id,
//! the id, and a PNG.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::book::Change;
use super::grid::Grid;
use super::pencil::{self, Tip};
use super::source::{Do, Form, Look, Part, Picture};

/// The version of these messages. Both sides use the lower of the two.
pub(crate) const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Heard {
    /// Opens the talk: which version, and the language its owner reads.
    Hello {
        v: u32,
        lang: String,
        /// The buttons are all it shows. An older app doesn't say, and
        /// [`Said::Show`] means nothing to it.
        #[serde(default)]
        full: Option<bool>,
        /// It has a Pencil's menu, and wants to know what is in it.
        #[serde(default)]
        pencil: bool,
    },
    /// Someone looks at the buttons, or no longer.
    Look { on: bool },
    Press {
        n: u32,
        button: u32,
        #[serde(default)]
        part: Part,
        /// The device's clock, as in its other input.
        at: u64,
        /// The button's `tap` when it was pressed.
        #[serde(default)]
        saw: Option<String>,
        /// Where the Pencil was, for one in its menu.
        #[serde(default)]
        tip: Option<Tip>,
    },
    /// One of the drawing actions by its name, wherever the menu has it. A
    /// device can do one with a gesture of its Pencil, without the menu.
    Draw {
        n: u32,
        what: String,
        at: u64,
        #[serde(default)]
        tip: Option<Tip>,
    },
    /// Pictures the device doesn't have yet.
    Want { pictures: Vec<String> },
    /// What could go on a button, or into the Pencil's menu?
    Find {
        n: u32,
        #[serde(default)]
        pencil: bool,
    },
    Change {
        n: u32,
        #[serde(rename = "do")]
        change: Wish,
    },
}

/// A change as the device asks for it. It never says what a button does in
/// its own words: it picks an offer, or gives keys or a page to open, which
/// their source checks.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Wish {
    Grid {
        page: u32,
        grid: Option<Grid>,
    },
    AddAt {
        page: u32,
        slot: usize,
        #[serde(flatten)]
        what: New,
    },
    Pin {
        button: u32,
        page: u32,
        slot: usize,
        swap: Option<u32>,
    },
    Add {
        page: u32,
        at: usize,
        #[serde(flatten)]
        what: New,
    },
    Move {
        button: u32,
        page: u32,
        at: usize,
    },
    Remove {
        button: u32,
    },
    Name {
        button: u32,
        name: Option<String>,
    },
    Picture {
        button: u32,
        picture: Option<String>,
    },
    AddPage,
    RemovePage {
        page: u32,
    },
    Undo,
    /// To the Pencil's menu instead of the pages.
    Pencil(RingWish),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RingWish {
    Add {
        at: usize,
        #[serde(flatten)]
        what: New,
    },
    Set {
        place: u32,
        #[serde(flatten)]
        what: New,
    },
    Move {
        place: u32,
        at: usize,
    },
    Remove {
        place: u32,
    },
    Reset,
}

/// What a [`Wish`] changes.
#[derive(Debug, PartialEq)]
pub(crate) enum Wished {
    Pages(Change),
    Ring(pencil::Change),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum New {
    Offer(String),
    Keys(Value),
    Web(String),
}

impl Wish {
    /// It is about the Pencil's menu.
    pub fn is_for_the_pencil(&self) -> bool {
        matches!(self, Self::Pencil(_))
    }

    /// The change it stands for, once `find` knows what a new button does.
    pub fn change<E>(self, find: impl FnOnce(New) -> Result<Do, E>) -> Result<Wished, E> {
        Ok(Wished::Pages(match self {
            Self::Pencil(wish) => return wish.change(find).map(Wished::Ring),
            Self::Grid { page, grid } => Change::Grid { page, grid },
            Self::AddAt { page, slot, what } => Change::AddAt {
                page,
                slot,
                what: find(what)?,
            },
            Self::Pin {
                button,
                page,
                slot,
                swap,
            } => Change::Pin {
                button,
                page,
                slot,
                swap,
            },
            Self::Add { page, at, what } => Change::Add {
                page,
                at,
                what: find(what)?,
            },
            Self::Move { button, page, at } => Change::Move { button, page, at },
            Self::Remove { button } => Change::Remove { button },
            Self::Name { button, name } => Change::Name { button, name },
            Self::Picture { button, picture } => Change::Picture { button, picture },
            Self::AddPage => Change::AddPage,
            Self::RemovePage { page } => Change::RemovePage { page },
            Self::Undo => Change::Undo,
        }))
    }
}

impl RingWish {
    fn change<E>(self, find: impl FnOnce(New) -> Result<Do, E>) -> Result<pencil::Change, E> {
        use pencil::Change;
        Ok(match self {
            Self::Add { at, what } => Change::Add {
                at,
                what: find(what)?,
            },
            Self::Set { place, what } => Change::Set {
                place,
                what: find(what)?,
            },
            Self::Move { place, at } => Change::Move { place, at },
            Self::Remove { place } => Change::Remove { place },
            Self::Reset => Change::Reset,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Said {
    Pages {
        v: u32,
        computer: String,
        pages: Vec<PageSaid>,
        undo: bool,
        /// Only for a device that asked for it. Its own sign that this
        /// computer has it.
        #[serde(skip_serializing_if = "Option::is_none")]
        pencil: Option<RingSaid>,
    },
    /// How buttons are now: those that changed since the last one.
    State {
        of: BTreeMap<u32, NowSaid>,
    },
    /// Whether the computer takes presses, and in words why not.
    Pc {
        ready: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        says: Option<String>,
    },
    /// What came of a press or a change.
    Done {
        n: u32,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        says: Option<String>,
    },
    Offers {
        n: u32,
        groups: Vec<GroupSaid>,
    },
    /// The last change couldn't be written to the disk.
    Unsaved {
        says: String,
    },
    /// Show nothing but the buttons, or the screen again.
    Show {
        full: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct PageSaid {
    pub id: u32,
    /// Null means automatic. Missing means an older host without a grid editor.
    pub grid: Option<Grid>,
    pub buttons: Vec<ButtonSaid>,
}

/// The Pencil's menu, clockwise from the top.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct RingSaid {
    pub places: Vec<ButtonSaid>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct ButtonSaid {
    pub id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<usize>,
    pub form: Form,
    pub name: String,
    /// What it does, in a sentence.
    pub does: String,
    pub symbol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct NowSaid {
    pub look: Look,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub says: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub more: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// What a press would do now, where a wrong one hurts. The device sends
    /// it back with the press.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tap: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct GroupSaid {
    pub id: &'static str,
    pub name: String,
    pub searching: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub offers: Vec<OfferSaid>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct OfferSaid {
    pub id: String,
    pub form: Form,
    pub name: String,
    /// What it does, in a sentence.
    pub does: String,
    pub symbol: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
}

impl Said {
    pub fn bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&json!(self)).expect("messages are plain data")
    }
}

pub(crate) fn picture(picture: &Picture) -> Vec<u8> {
    let mut bytes = vec![1, picture.id.len() as u8];
    bytes.extend_from_slice(picture.id.as_bytes());
    bytes.extend_from_slice(&picture.png);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(text: &str) -> Heard {
        serde_json::from_str(text).unwrap()
    }

    /// The Swift tests read and write the same lines.
    #[test]
    fn fixed_pages_use_optional_fields_and_distinct_exact_edits() {
        let grid = Grid {
            columns: 4,
            rows: 3,
        };
        let pages = Said::Pages {
            v: 1,
            computer: "PC".into(),
            undo: false,
            pencil: None,
            pages: vec![
                PageSaid {
                    id: 1,
                    grid: Some(grid),
                    buttons: vec![ButtonSaid {
                        id: 2,
                        slot: Some(11),
                        form: Form::Button,
                        name: "Record".into(),
                        does: String::new(),
                        symbol: "circle".into(),
                        picture: None,
                    }],
                },
                PageSaid {
                    id: 3,
                    grid: None,
                    buttons: vec![],
                },
            ],
        };
        let said: Value = serde_json::from_slice(&pages.bytes()).unwrap();
        assert_eq!(
            said["pages"]["pages"],
            json!([
                {"id":1,"grid":{"columns":4,"rows":3},"buttons":[{"id":2,"slot":11,"form":"button","name":"Record","does":"","symbol":"circle"}]},
                {"id":3,"grid":null,"buttons":[]}
            ])
        );
        let change = |text: &str| {
            let Heard::Change { change, .. } = heard(text) else {
                panic!()
            };
            change
        };
        assert_eq!(
            change(r#"{"change":{"n":8,"do":{"grid":{"page":1,"grid":{"columns":4,"rows":3}}}}}"#),
            Wish::Grid {
                page: 1,
                grid: Some(grid)
            }
        );
        assert_eq!(
            change(r#"{"change":{"n":9,"do":{"pin":{"button":2,"page":1,"slot":7,"swap":4}}}}"#),
            Wish::Pin {
                button: 2,
                page: 1,
                slot: 7,
                swap: Some(4)
            }
        );
        assert_eq!(
            change(r#"{"change":{"n":10,"do":{"add_at":{"page":1,"slot":9,"offer":"record"}}}}"#),
            Wish::AddAt {
                page: 1,
                slot: 9,
                what: New::Offer("record".into())
            }
        );
    }

    #[test]
    fn the_device_is_understood() {
        assert_eq!(
            heard(r#"{"hello":{"v":1,"lang":"de"}}"#),
            Heard::Hello {
                v: 1,
                lang: "de".into(),
                full: None,
                pencil: false,
            }
        );
        assert_eq!(
            heard(r#"{"hello":{"full":true,"lang":"de","v":1}}"#),
            Heard::Hello {
                v: 1,
                lang: "de".into(),
                full: Some(true),
                pencil: false,
            }
        );
        assert_eq!(
            heard(r#"{"press":{"n":7,"button":12,"part":"more","at":99}}"#),
            Heard::Press {
                n: 7,
                button: 12,
                part: Part::More,
                at: 99,
                saw: None,
                tip: None,
            }
        );
        assert_eq!(
            heard(r#"{"press":{"n":8,"button":3,"part":"middle","at":99,"saw":"start"}}"#),
            Heard::Press {
                n: 8,
                button: 3,
                part: Part::Middle,
                at: 99,
                saw: Some("start".into()),
                tip: None,
            }
        );
        let change = |text: &str| match heard(&format!(r#"{{"change":{{"n":1,"do":{text}}}}}"#)) {
            Heard::Change { n: 1, change } => change,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            change(r#"{"add":{"page":1,"at":3,"offer":"ab12"}}"#),
            Wish::Add {
                page: 1,
                at: 3,
                what: New::Offer("ab12".into())
            }
        );
        assert_eq!(
            change(r#"{"name":{"button":4,"name":null}}"#),
            Wish::Name {
                button: 4,
                name: None
            }
        );
        assert_eq!(change(r#""add_page""#), Wish::AddPage);
        assert_eq!(change(r#""undo""#), Wish::Undo);
        assert_eq!(
            heard(r#"{"find":{"n":3}}"#),
            Heard::Find {
                n: 3,
                pencil: false
            }
        );
        // From a later version: skipped.
        assert!(serde_json::from_str::<Heard>(r#"{"dance":{"n":1}}"#).is_err());
        assert_eq!(
            heard(r#"{"look":{"on":true,"page":3}}"#),
            Heard::Look { on: true }
        );
    }

    /// The Swift tests write the same lines.
    #[test]
    fn the_pencils_menu_is_understood() {
        assert_eq!(
            heard(r#"{"hello":{"full":false,"lang":"de","pencil":true,"v":1}}"#),
            Heard::Hello {
                v: 1,
                lang: "de".into(),
                full: Some(false),
                pencil: true,
            }
        );
        assert_eq!(
            heard(
                r#"{"press":{"at":99,"button":3,"n":8,"part":"middle","tip":{"map":2,"x":7,"y":65535}}}"#
            ),
            Heard::Press {
                n: 8,
                button: 3,
                part: Part::Middle,
                at: 99,
                saw: None,
                tip: Some(Tip {
                    x: 7,
                    y: 65535,
                    map: 2
                }),
            }
        );
        assert_eq!(
            heard(r#"{"draw":{"at":99,"n":8,"tip":{"map":0,"x":7,"y":9},"what":"undo"}}"#),
            Heard::Draw {
                n: 8,
                what: "undo".into(),
                at: 99,
                tip: Some(Tip { x: 7, y: 9, map: 0 }),
            }
        );
        assert_eq!(
            heard(r#"{"find":{"n":3,"pencil":true}}"#),
            Heard::Find { n: 3, pencil: true }
        );
        let change = |text: &str| {
            let text = format!(r#"{{"change":{{"do":{{"pencil":{text}}},"n":1}}}}"#);
            match heard(&text) {
                Heard::Change {
                    n: 1,
                    change: Wish::Pencil(wish),
                } => wish,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            change(r#"{"set":{"keys":{"key":"B","mods":[]},"place":12}}"#),
            RingWish::Set {
                place: 12,
                what: New::Keys(json!({"key": "B", "mods": []}))
            }
        );
        assert_eq!(
            change(r#"{"add":{"at":6,"offer":"ab12"}}"#),
            RingWish::Add {
                at: 6,
                what: New::Offer("ab12".into())
            }
        );
        assert_eq!(
            change(r#"{"move":{"at":0,"place":12}}"#),
            RingWish::Move { place: 12, at: 0 }
        );
        assert_eq!(
            change(r#"{"remove":{"place":12}}"#),
            RingWish::Remove { place: 12 }
        );
        assert_eq!(change(r#""reset""#), RingWish::Reset);
    }

    #[test]
    fn the_computer_says_no_more_than_it_has_to() {
        let state = Said::State {
            of: BTreeMap::from([(
                3,
                NowSaid {
                    look: Look::Muted,
                    says: Some("Muted".into()),
                    more: None,
                    level: None,
                    picture: None,
                    tap: Some("start"),
                },
            )]),
        };
        assert_eq!(
            String::from_utf8(state.bytes()).unwrap(),
            r#"{"state":{"of":{"3":{"look":"muted","says":"Muted","tap":"start"}}}}"#
        );
        assert_eq!(
            String::from_utf8(Said::Show { full: true }.bytes()).unwrap(),
            r#"{"show":{"full":true}}"#
        );
        let bytes = picture(&Picture {
            id: "ab".into(),
            png: vec![9, 9],
        });
        assert_eq!(bytes, [1, 2, b'a', b'b', 9, 9]);
    }
}
