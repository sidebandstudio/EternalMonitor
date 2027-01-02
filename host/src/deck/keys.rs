//! Shortcuts: keys pressed together. Never text, never the Windows key, and
//! nothing Windows keeps to itself.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::source::{say, say_with, Do, Face, Group, Look, Now, Offer, Press, Source, Words};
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
#[cfg(not(target_os = "macos"))]
pub(super) const NAMED: &[Named] = &[
    ("enter", || say("Enter")),
    ("esc", || say("Esc")),
    ("tab", || sign("Tab")),
    ("space", || say("Space")),
    ("backspace", || say("Backspace")),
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
/// As they are pressed on a Mac's own keyboard. It has no more than these.
#[cfg(target_os = "macos")]
pub(super) const NAMED: &[Named] = &[
    ("enter", || sign("↩")),
    ("esc", || sign("Esc")),
    ("tab", || sign("⇥")),
    ("space", || say("Space")),
    ("backspace", || sign("Delete")),
    ("delete", || sign("Fn + Delete")),
    ("home", || sign("Fn + ←")),
    ("end", || sign("Fn + →")),
    ("page_up", || sign("Fn + ↑")),
    ("page_down", || sign("Fn + ↓")),
    ("left", || sign("←")),
    ("right", || sign("→")),
    ("up", || sign("↑")),
    ("down", || sign("↓")),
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
    pub fn new(mods: &[Mod], key: &str) -> Self {
        Self {
            mods: mods.into(),
            key: key.into(),
        }
    }

    /// With Ctrl, or Command on a Mac.
    pub fn main(mods: &[Mod], key: &str) -> Self {
        let main = if cfg!(target_os = "macos") {
            Mod::Cmd
        } else {
            Mod::Ctrl
        };
        let mut mods = [mods, &[main]].concat();
        mods.sort_unstable();
        Self::new(&mods, key)
    }

    /// They type a character: nothing is held but Shift.
    pub fn alone(&self) -> bool {
        self.mods.iter().all(|held| *held == Mod::Shift)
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

    /// In the order and spelling they are kept in.
    fn spelled(mut self) -> Self {
        self.mods.sort_unstable();
        self.mods.dedup();
        self.key = if self.key.chars().count() == 1 {
            self.key.to_uppercase()
        } else {
            self.key.to_lowercase()
        };
        self
    }

    /// [`Self::spelled`], if they are a shortcut this computer takes.
    fn checked(self) -> Result<Self, Words> {
        let keys = self.spelled();
        let named = keys.function().is_some() || NAMED.iter().any(|(id, _)| *id == keys.key);
        if !named && keys.character().is_none() {
            return Err(say("This key isn't available."));
        }
        if keys.mods.contains(&Mod::Cmd) && !cfg!(target_os = "macos") {
            return Err(say("The Windows key can't be part of a shortcut."));
        }
        // Alone, or with Shift, a character is text. On a Mac with Option,
        // too.
        let mac = cfg!(target_os = "macos");
        let text = |held: &Mod| *held == Mod::Shift || mac && *held == Mod::Alt;
        let types = !named || matches!(keys.key.as_str(), "plus" | "minus");
        if types && keys.mods.iter().all(text) {
            return Err(if mac {
                say("Add Command or Ctrl to this key.")
            } else {
                say("Add Ctrl or Alt to this key.")
            });
        }
        if mac {
            return Ok(keys);
        }
        // Ctrl + Esc is another Windows key: it opens Start.
        let start = keys.key == "esc" && keys.mods == [Mod::Ctrl];
        let secure = keys.key == "delete" && keys.mods.starts_with(&[Mod::Ctrl, Mod::Alt]);
        if start || secure {
            return Err(say("Windows keeps this shortcut to itself."));
        }
        Ok(keys)
    }

    /// Whether the keyboard, as it is set now, makes a character of them.
    /// Ctrl and Alt together do on many: they are AltGr.
    fn type_text(&self) -> bool {
        #[cfg(windows)]
        return super::windows::types(self);
        #[cfg(not(windows))]
        false
    }

    pub fn does(&self, lang: Lang) -> Words {
        say_with("Presses {keys}", &[("keys", &self.name().spoken(lang))])
    }

    pub fn name(&self) -> Words {
        let mac = cfg!(target_os = "macos");
        let held = self.mods.iter().map(|held| match held {
            Mod::Ctrl if mac => sign("Ctrl"),
            Mod::Ctrl => say("Ctrl"),
            Mod::Alt if mac => sign("Option"),
            Mod::Alt => sign("Alt"),
            Mod::Shift if mac => sign("⇧"),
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

/// One key that types a character, alone or with Shift. Never on a page: see
/// [`super::pencil`].
pub(super) fn alone(keys: &Value) -> Option<Keys> {
    let keys = Keys::deserialize(keys).ok()?.spelled();
    let types = keys.character().is_some() || matches!(keys.key.as_str(), "plus" | "minus");
    (types && keys.alone()).then_some(keys)
}

fn text() -> Words {
    say("These keys type a character, so they can't be a shortcut.")
}

/// Shortcuts most programs share: what, its name and picture, and its keys.
fn common() -> [(&'static str, Words, &'static str, Keys); 11] {
    let with = |key| Keys::main(&[], key);
    let switch = if cfg!(target_os = "macos") {
        Mod::Cmd
    } else {
        Mod::Alt
    };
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
        (
            "switch_apps",
            say("Switch apps"),
            "keys",
            Keys::new(&[switch], "tab"),
        ),
    ]
}

pub(crate) trait Keyboard {
    /// Presses the keys and lets them go. False if this keyboard has no such
    /// key, or only on another shortcut.
    fn press(&mut self, keys: &Keys) -> bool;

    /// Why it can't press any at the moment, if so.
    fn blocked(&self) -> Option<Words> {
        None
    }

    /// What to do about that.
    fn note(&self) -> Option<Words> {
        None
    }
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
    keys_of(what).map_or_else(super::unknown, |keys| keys.does(lang))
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
            note: self.0.note(),
        }]
    }

    fn face(&mut self, what: &Do) -> Face {
        let face = if what.what == "own" {
            keys_of(what).map(|keys| Face::new("keys", keys.name()))
        } else {
            let mut common = common().into_iter();
            let found = common.find(|(id, ..)| *id == what.what);
            found.map(|(_, name, symbol, _)| Face::new(symbol, name))
        };
        let Some(mut face) = face else {
            return super::unknown_face();
        };
        if let Some(why) = self.0.blocked() {
            face.now = Now::new(Look::Gone, why);
        }
        face
    }

    fn press(&mut self, what: &Do, _: &Press) -> Result<(), Words> {
        let keys = keys_of(what).ok_or_else(super::unknown)?;
        if let Some(why) = self.0.blocked() {
            return Err(why);
        }
        // The keyboard can have been set to another language since.
        if keys.type_text() {
            return Err(text());
        }
        let done = self.0.press(&keys);
        done.then_some(())
            .ok_or_else(|| say("This keyboard can't press this shortcut."))
    }
}

/// How each named key is written with every key that can be held.
#[cfg(test)]
pub(crate) fn written() -> Vec<String> {
    let mut held = vec![Mod::Ctrl, Mod::Alt, Mod::Shift];
    if cfg!(target_os = "macos") {
        held.push(Mod::Cmd);
    }
    let name = |key| Keys::new(&held, key).name().spoken(crate::i18n::Lang::En);
    NAMED.iter().map(|(key, _)| name(key)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn name(keys: Value) -> String {
        let what = checked(&keys).unwrap();
        Shortcuts(Nothing(None)).face(&what).name.spoken(Lang::En)
    }

    struct Nothing(Option<&'static str>);

    #[test]
    fn switch_apps_presses_the_system_shortcut() {
        let mut shortcuts = Shortcuts(Nothing(None));
        let switch = Do::new("keys", "switch_apps", Value::Null);
        assert!(shortcuts.offers()[0]
            .offers
            .iter()
            .any(|o| o.what == switch));
        let modifier = if cfg!(target_os = "macos") {
            Mod::Cmd
        } else {
            Mod::Alt
        };
        let expected = Keys::new(&[modifier], "tab");
        assert_eq!(keys_of(&switch), Some(expected.clone()));
        assert_eq!(expected.clone().checked().unwrap(), expected);
    }
    impl Keyboard for Nothing {
        fn press(&mut self, _: &Keys) -> bool {
            true
        }
        fn blocked(&self) -> Option<Words> {
            self.0.map(sign)
        }
    }

    #[test]
    fn a_keyboard_that_may_not_press_says_so() {
        let copy = Do::new("keys", "copy", Value::Null);
        let press = Press::on(Default::default());
        let mut shortcuts = Shortcuts(Nothing(None));
        assert_eq!(shortcuts.face(&copy).now, Now::default());
        assert_eq!(shortcuts.press(&copy, &press), Ok(()));
        shortcuts.0 .0 = Some("Not allowed");
        assert_eq!(shortcuts.face(&copy).now.look, Look::Gone);
        assert_eq!(shortcuts.press(&copy, &press), Err(sign("Not allowed")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_shortcut_is_named_as_it_is_pressed_on_a_mac() {
        for (keys, wanted) in [
            (json!({"mods": ["cmd", "shift"], "key": "s"}), "⇧ + ⌘ + S"),
            (
                json!({"mods": ["alt", "cmd"], "key": "esc"}),
                "Option + ⌘ + Esc",
            ),
            (json!({"mods": ["ctrl"], "key": "f5"}), "Ctrl + F5"),
            (json!({"key": "home"}), "Fn + ←"),
        ] {
            assert_eq!(name(keys), wanted);
        }
    }

    /// Option is how a Mac types @ and €.
    #[cfg(target_os = "macos")]
    #[test]
    fn option_makes_text_and_no_shortcut() {
        for mods in [json!(["alt"]), json!(["alt", "shift"])] {
            for key in ["l", "plus"] {
                assert!(checked(&json!({ "mods": mods, "key": key })).is_err());
            }
            assert!(checked(&json!({ "mods": mods, "key": "left" })).is_ok());
        }
        assert!(checked(&json!({"mods": ["alt", "cmd"], "key": "l"})).is_ok());
        // Keys a Mac has none of.
        for key in ["insert", "print", "pause"] {
            assert!(checked(&json!({ "key": key })).is_err(), "{key}");
        }
    }

    #[cfg(not(target_os = "macos"))]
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
    #[cfg(not(target_os = "macos"))]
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
            json!({"key": "plus"}),
            json!({"mods": ["shift"], "key": "minus"}),
            json!(null),
        ] {
            assert!(checked(&keys).is_err(), "{keys}");
            assert_eq!(keys_of(&Do::new("keys", "own", keys)), None);
        }
        // Windows keeps the first two, and has no ⌘.
        for keys in [
            json!({"mods": ["alt", "ctrl"], "key": "delete"}),
            json!({"mods": ["ctrl"], "key": "esc"}),
            json!({"mods": ["cmd"], "key": "r"}),
        ] {
            assert_eq!(checked(&keys).is_ok(), cfg!(target_os = "macos"), "{keys}");
        }
    }

    #[test]
    fn every_common_shortcut_is_one() {
        for (id, _, symbol, keys) in common() {
            assert_eq!(keys.clone().checked(), Ok(keys), "{id}");
            assert!(super::super::source::SYMBOLS.contains(&symbol));
        }
    }
}
