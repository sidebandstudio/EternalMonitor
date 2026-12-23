//! Shortcuts: keys pressed together. Never text, never the Windows key, and
//! nothing Windows keeps to itself.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::source::{say, say_with, Do, Face, Group, Offer, Press, Source, Words};
use crate::i18n::Lang;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mod {
    Ctrl,
    Alt,
    Shift,
    /// Only on a Mac.
    Cmd,
}

/// Keys that have a name instead of a character. The first is what the file
/// and the device say, the second what is on the key where its reader lives.
type Named = (&'static str, fn() -> Words);
pub(super) const NAMED: [Named; 19] = [
    ("enter", || say("Enter")),
    ("esc", || say("Esc")),
    ("tab", || sign("Tab")),
    ("space", || sign("␣")),
    ("backspace", || sign("⌫")),
    ("delete", || say("Del")),
    ("insert", || say("Ins")),
    ("home", || say("Home")),
    ("end", || say("End")),
    ("page_up", || say("PgUp")),
    ("page_down", || say("PgDn")),
    ("left", || sign("←")),
    ("right", || sign("→")),
    ("up", || sign("↑")),
    ("down", || sign("↓")),
    ("print", || say("PrtSc")),
    ("pause", || say("Pause")),
    ("plus", || sign("+")),
    ("minus", || sign("−")),
];

/// The same everywhere.
fn sign(on_the_key: &str) -> Words {
    Words::Name(on_the_key.into())
}

/// Keys pressed together: `{"mods": ["ctrl"], "key": "C"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Keys {
    #[serde(default)]
    pub mods: Vec<Mod>,
    /// A character of the keyboard, `f1` to `f24`, or one of [`NAMED`].
    pub key: String,
}

impl Keys {
    fn new(mods: &[Mod], key: &str) -> Self {
        Self {
            mods: mods.into(),
            key: key.into(),
        }
    }

    /// `f5` is 5.
    pub fn function(&self) -> Option<u8> {
        let number: u8 = self.key.strip_prefix('f')?.parse().ok()?;
        (1..=24).contains(&number).then_some(number)
    }

    pub fn character(&self) -> Option<char> {
        let mut characters = self.key.chars();
        let first = characters.next()?;
        (characters.next().is_none() && !first.is_control() && !first.is_whitespace())
            .then_some(first)
    }

    /// In the order and spelling they are kept in, if they are a shortcut
    /// this computer takes.
    fn checked(mut self) -> Result<Self, Words> {
        self.mods.sort_unstable();
        self.mods.dedup();
        self.key = if self.key.chars().count() == 1 {
            self.key.to_uppercase()
        } else {
            self.key.to_lowercase()
        };
        let named = self.function().is_some() || NAMED.iter().any(|(id, _)| *id == self.key);
        if !named && self.character().is_none() {
            return Err(say("This key isn't available."));
        }
        if self.mods.contains(&Mod::Cmd) && !cfg!(target_os = "macos") {
            return Err(say("The Windows key can't be part of a shortcut."));
        }
        // Alone, or with Shift, a character is text.
        let holds = self.mods.iter().any(|held| *held != Mod::Shift);
        if !named && !holds {
            return Err(say("Add Ctrl or Alt to this key."));
        }
        // Ctrl + Esc is another Windows key: it opens Start.
        let start = self.key == "esc" && self.mods == [Mod::Ctrl];
        let secure = self.key == "delete" && self.mods.starts_with(&[Mod::Ctrl, Mod::Alt]);
        if start || secure {
            return Err(say("Windows keeps this shortcut to itself."));
        }
        Ok(self)
    }

    /// Whether the keyboard, as it is set now, makes a character of them.
    /// Ctrl and Alt together do on many: they are AltGr.
    fn type_text(&self) -> bool {
        #[cfg(windows)]
        return super::windows::types(self);
        #[cfg(not(windows))]
        false
    }

    fn name(&self) -> Words {
        let held = self.mods.iter().map(|held| match held {
            Mod::Ctrl => say("Ctrl"),
            Mod::Alt => sign("Alt"),
            Mod::Shift => say("Shift"),
            Mod::Cmd => sign("⌘"),
        });
        let named = NAMED.iter().find(|(id, _)| *id == self.key);
        let key = named.map_or_else(|| sign(&self.key.to_uppercase()), |(_, name)| name());
        Words::Keys(held.chain([key]).collect())
    }
}

/// The button for a shortcut of one's own.
pub fn checked(keys: &Value) -> Result<Do, Words> {
    let keys = Keys::deserialize(keys)
        .map_err(|_| say("This key isn't available."))?
        .checked()?;
    if keys.type_text() {
        return Err(text());
    }
    let with = serde_json::to_value(keys).expect("keys are plain data");
    Ok(Do::new("keys", "own", with))
}

fn text() -> Words {
    say("These keys type a character, so they can't be a shortcut.")
}

/// Shortcuts most programs share: what, its name and picture, and its keys.
fn common() -> [(&'static str, Words, &'static str, Keys); 10] {
    let main = if cfg!(target_os = "macos") {
        Mod::Cmd
    } else {
        Mod::Ctrl
    };
    let with = |key| Keys::new(&[main], key);
    let full_screen = if cfg!(target_os = "macos") {
        Keys::new(&[Mod::Ctrl, Mod::Cmd], "F")
    } else {
        Keys::new(&[], "f11")
    };
    [
        ("copy", say("Copy"), "copy", with("C")),
        ("paste", say("Paste"), "paste", with("V")),
        ("undo", say("Undo"), "undo", with("Z")),
        ("save", say("Save"), "save", with("S")),
        ("find", say("Find"), "search", with("F")),
        ("new_tab", say("New tab"), "add", with("T")),
        ("close_tab", say("Close the tab"), "close", with("W")),
        ("reload", say("Load again"), "reload", with("R")),
        (
            "full_screen",
            say("Full screen"),
            "full_screen",
            full_screen,
        ),
        ("print", say("Print"), "keys", with("P")),
    ]
}

pub(crate) trait Keyboard {
    /// Presses the keys and lets them go. False if this keyboard has no such
    /// key.
    fn press(&mut self, keys: &Keys) -> bool;
}

pub(crate) struct Shortcuts<K>(pub K);

fn keys_of(what: &Do) -> Option<Keys> {
    if what.what == "own" {
        // Checked again: the file can come from anywhere.
        return Keys::deserialize(&what.with).ok()?.checked().ok();
    }
    let mut common = common().into_iter();
    common.find(|(id, ..)| *id == what.what).map(|(.., k)| k)
}

pub(super) fn does(what: &Do, lang: Lang) -> Words {
    keys_of(what).map_or_else(super::unknown, |keys| {
        say_with("Presses {keys}", &[("keys", &keys.name().spoken(lang))])
    })
}

impl<K: Keyboard> Source for Shortcuts<K> {
    fn offers(&mut self) -> Vec<Group> {
        let offers = common().map(|(id, name, symbol, _)| Offer {
            what: Do::new("keys", id, Value::Null),
            face: Face::new(symbol, name),
        });
        vec![Group {
            id: "shortcuts",
            name: say("Shortcuts"),
            offers: offers.into(),
            searching: false,
            note: None,
        }]
    }

    fn face(&mut self, what: &Do) -> Face {
        if what.what == "own" {
            return keys_of(what)
                .map_or_else(super::unknown_face, |keys| Face::new("keys", keys.name()));
        }
        let mut common = common().into_iter();
        common
            .find(|(id, ..)| *id == what.what)
            .map_or_else(super::unknown_face, |(_, name, symbol, _)| {
                Face::new(symbol, name)
            })
    }

    fn press(&mut self, what: &Do, _: &Press) -> Result<(), Words> {
        let keys = keys_of(what).ok_or_else(super::unknown)?;
        // The keyboard can have been set to another language since.
        if keys.type_text() {
            return Err(text());
        }
        let done = self.0.press(&keys);
        done.then_some(())
            .ok_or_else(|| say("This keyboard has no such key."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn name(keys: Value) -> String {
        let what = checked(&keys).unwrap();
        struct Nothing;
        impl Keyboard for Nothing {
            fn press(&mut self, _: &Keys) -> bool {
                true
            }
        }
        Shortcuts(Nothing).face(&what).name.spoken(Lang::En)
    }

    #[test]
    fn a_shortcut_is_named_as_it_is_pressed() {
        assert_eq!(
            name(json!({"mods": ["shift", "ctrl"], "key": "m"})),
            "Ctrl + Shift + M"
        );
        assert_eq!(name(json!({"key": "F5"})), "F5");
        assert_eq!(name(json!({"mods": ["alt"], "key": "left"})), "Alt + ←");
        assert_eq!(name(json!({"mods": ["ctrl"], "key": "ö"})), "Ctrl + Ö");
    }

    /// The device can speak another language than the computer.
    #[test]
    fn a_shortcut_is_said_in_the_readers_language() {
        let what = checked(&json!({"mods": ["ctrl"], "key": "end"})).unwrap();
        let german = does(&what, Lang::De).spoken(Lang::De);
        assert!(german.contains("Strg + Ende"), "{german}");
        let english = does(&what, Lang::En).spoken(Lang::En);
        assert!(english.contains("Ctrl + End"), "{english}");
    }

    #[test]
    fn text_and_the_windows_key_are_no_shortcuts() {
        for keys in [
            json!({"key": "a"}),
            json!({"mods": ["shift"], "key": "a"}),
            json!({"mods": ["ctrl"], "key": "hello"}),
            json!({"mods": ["ctrl"], "key": ""}),
            json!({"mods": ["ctrl"], "key": "\n"}),
            json!({"mods": ["ctrl"], "key": "f25"}),
            json!({"mods": ["win"], "key": "r"}),
            json!({"mods": ["alt", "ctrl"], "key": "delete"}),
            json!({"mods": ["ctrl"], "key": "esc"}),
            json!(null),
        ] {
            assert!(checked(&keys).is_err(), "{keys}");
            assert_eq!(keys_of(&Do::new("keys", "own", keys)), None);
        }
        let cmd = checked(&json!({"mods": ["cmd"], "key": "r"}));
        assert_eq!(cmd.is_ok(), cfg!(target_os = "macos"));
    }

    #[test]
    fn every_common_shortcut_is_one() {
        for (id, _, symbol, keys) in common() {
            assert_eq!(keys.clone().checked(), Ok(keys), "{id}");
            assert!(super::super::source::SYMBOLS.contains(&symbol));
        }
    }
}
