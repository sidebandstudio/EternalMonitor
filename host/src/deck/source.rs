//! What a button can do. Everything that offers buttons does it through
//! [`Source`], EternalMonitor's own as well: sound, music, shortcuts,
//! programs, OBS. The rest of the deck knows no difference between them, and
//! neither does the file: a button says by whom it is carried out, and one of
//! a source this version lacks stays where it is.

use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::pencil::Click;
use crate::i18n::{self, Lang};

/// What a button does, as it is saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Do {
    /// The source, by its name in the file.
    pub by: String,
    /// Which of its things.
    pub what: String,
    /// What the source needs to know besides: a program, a shortcut.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub with: Value,
}

impl Do {
    pub fn new(by: &str, what: &str, with: Value) -> Self {
        Self {
            by: by.into(),
            what: what.into(),
            with,
        }
    }

    /// Names the same action in every list and on every start.
    pub fn id(&self) -> String {
        fingerprint(
            serde_json::to_string(self)
                .expect("an action is plain data")
                .as_bytes(),
        )
    }

    /// Text the source saved with the action.
    pub fn text(&self, key: &str) -> Option<&str> {
        self.with.get(key)?.as_str()
    }
}

pub(crate) fn fingerprint(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    digest.as_ref()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Text on a button. The computer and the device can speak different
/// languages, so it is put into words only where it is shown.
#[derive(Debug, Clone, PartialEq)]
pub enum Words {
    /// A text of the tables, with its placeholders filled in.
    Said(&'static str, Vec<(&'static str, String)>),
    /// A name: never translated.
    Name(String),
    /// Keys pressed together.
    Keys(Vec<Words>),
}

/// `key` of the tables, in the language of whoever reads it.
pub(crate) fn say(key: &'static str) -> Words {
    Words::Said(key, Vec::new())
}

pub(crate) fn say_with(key: &'static str, args: &[(&'static str, &str)]) -> Words {
    let args = args.iter().map(|(name, value)| (*name, (*value).into()));
    Words::Said(key, args.collect())
}

/// A press went out and nobody said what came of it.
pub(crate) fn no_answer() -> Words {
    say("No answer")
}

impl Words {
    /// In reading order, for the device.
    pub fn spoken(&self, lang: Lang) -> String {
        match self {
            Self::Said(key, args) => {
                let args: Vec<_> = args.iter().map(|(n, v)| (*n, v.as_str())).collect();
                i18n::spoken(lang, key, &args)
            }
            Self::Name(name) => name.clone(),
            Self::Keys(keys) => together(keys.iter().map(|key| key.spoken(lang))),
        }
    }

    /// As the window draws it.
    pub fn shown(&self) -> String {
        match self {
            Self::Said(key, args) if args.is_empty() => i18n::tr(key).into(),
            Self::Said(key, args) => {
                let args: Vec<_> = args.iter().map(|(n, v)| (*n, v.as_str())).collect();
                i18n::trf(key, &args)
            }
            Self::Name(name) => name.clone(),
            Self::Keys(keys) => together(keys.iter().map(Self::shown)),
        }
    }
}

fn together(keys: impl Iterator<Item = String>) -> String {
    keys.collect::<Vec<_>>().join(" + ")
}

/// How a button is built. A device that doesn't know a form draws an
/// ordinary button, whose press does the most obvious thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Form {
    Button,
    /// Less and more, with a bar between them. Two wide.
    Level,
    /// What plays, with back, play and next. Three wide.
    Player,
}

impl Form {
    pub fn width(self) -> usize {
        match self {
            Self::Button => 1,
            Self::Level => 2,
            Self::Player => 3,
        }
    }

    /// The form of a source's action. Known without asking the source, as a
    /// page has to be laid out before the first look at the computer.
    pub fn of(what: &Do) -> Self {
        match (what.by.as_str(), what.what.as_str()) {
            ("sound", "volume") => Self::Level,
            ("music", "player") => Self::Player,
            _ => Self::Button,
        }
    }
}

/// Which part of a button was pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    #[default]
    Middle,
    Less,
    More,
    Back,
    Next,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    #[default]
    Plain,
    /// It is on: a program plays, a scene is on air.
    On,
    /// It is on and someone should know: live, recording.
    Hot,
    /// Something is off that is usually on: muted.
    Muted,
    /// It waits for a second press.
    Ask,
    /// It is on and doesn't work at the moment: the stream is lost.
    Warn,
    /// It can't do anything now. `says` tells why.
    Gone,
}

/// How a button is at the moment.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Now {
    /// Its state in words, so that no colour has to be understood.
    pub says: Option<Words>,
    /// A second line: who plays what `says` names.
    pub more: Option<Words>,
    /// 0 to 100, for [`Form::Level`].
    pub level: Option<u8>,
    pub look: Look,
    /// The cover of what plays, instead of the button's own picture.
    pub picture: Option<Arc<Picture>>,
    /// What a press would do now, where a wrong one hurts. A press brings
    /// back what its button said: [`Press::saw`].
    pub tap: Option<&'static str>,
}

impl Now {
    pub(crate) fn new(look: Look, says: Words) -> Self {
        Self {
            says: Some(says),
            look,
            ..Self::default()
        }
    }
}

/// A picture, named after what is in it, so that a device asks for each only
/// once.
#[derive(PartialEq)]
pub struct Picture {
    pub id: String,
    pub png: Vec<u8>,
}

impl Picture {
    pub(crate) fn new(png: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            id: fingerprint(&png),
            png,
        })
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({})", self.id)
    }
}

/// How a button looks.
#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    pub name: Words,
    /// One of [`SYMBOLS`]. A device draws it in its own style.
    pub symbol: &'static str,
    /// The program's own icon, if it has one.
    pub picture: Option<Arc<Picture>>,
    pub now: Now,
}

impl Face {
    pub(crate) fn new(symbol: &'static str, name: Words) -> Self {
        let known = SYMBOLS.contains(&symbol) || super::pencil::SYMBOLS.contains(&symbol);
        debug_assert!(known, "{symbol}");
        Self {
            name,
            symbol,
            picture: None,
            now: Now::default(),
        }
    }
}

/// The pictures a button can have, besides a program's own. Names, not
/// drawings: the window and the device each have their own for them.
pub const SYMBOLS: [&str; 30] = [
    "volume",
    "muted",
    "microphone",
    "music",
    "play",
    "next",
    "back",
    "keys",
    "program",
    "folder",
    "web",
    "copy",
    "paste",
    "undo",
    "save",
    "search",
    "add",
    "close",
    "reload",
    "full_screen",
    "camera",
    "record",
    "live",
    "scene",
    "chat",
    "mail",
    "game",
    "star",
    "heart",
    "lightning",
];

/// What the picture `symbol` shows, for who can't see it.
pub fn symbol_name(symbol: &str) -> Words {
    match symbol {
        "volume" => say("Volume"),
        "muted" => say("Muted"),
        "microphone" => say("Microphone"),
        "music" => say("Music"),
        "play" => say("Play or pause"),
        "next" => say("Next title"),
        "back" => say("Previous title"),
        "keys" => say("Keyboard"),
        "program" => say("Programs"),
        "folder" => say("Folders"),
        "web" => say("Web page"),
        "copy" => say("Copy"),
        "paste" => say("Paste"),
        "undo" => say("Undo"),
        "save" => say("Save"),
        "search" => say("Find"),
        "add" => say("Add"),
        "close" => say("Close"),
        "reload" => say("Load again"),
        "full_screen" => say("Full screen"),
        "camera" => say("Camera"),
        "record" => say("Record"),
        "live" => say("Go live"),
        "scene" => say("Scene"),
        "chat" => say("Chat"),
        "mail" => say("Mail"),
        "game" => say("Game"),
        "star" => say("Star"),
        "heart" => say("Heart"),
        "lightning" => say("Lightning"),
        other => Words::Name(other.into()),
    }
}

/// Something that can be put on a button.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub what: Do,
    pub face: Face,
}

/// Offers that belong together, as one tab of the list.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub id: &'static str,
    pub name: Words,
    pub offers: Vec<Offer>,
    /// More are being looked for.
    pub searching: bool,
    /// What there is to know about them, above all why there are none.
    pub note: Option<Words>,
}

/// A press on its way to its source.
#[derive(Debug, Clone, PartialEq)]
pub struct Press {
    pub part: Part,
    /// When the finger was there.
    pub at: Instant,
    /// [`Now::tap`] of the button that was pressed.
    pub saw: Option<String>,
    /// Where the Pencil was, for a press of its menu.
    pub(crate) click: Option<Click>,
}

impl Press {
    /// Just now, on a button that says nothing about a press.
    pub fn on(part: Part) -> Self {
        Self {
            part,
            at: Instant::now(),
            saw: None,
            click: None,
        }
    }
}

/// Something that offers buttons and carries out their presses. It is made
/// and called on a thread of its own, so what takes long holds up only its
/// own buttons.
pub trait Source {
    /// Looks at the computer again. While someone sees the buttons this
    /// comes several times a second.
    fn refresh(&mut self) {}

    fn offers(&mut self) -> Vec<Group>;

    /// Which of its actions a first page starts with.
    fn first(&mut self) -> Vec<Do> {
        Vec::new()
    }

    fn face(&mut self, what: &Do) -> Face;

    /// Carries out a press, or says why not.
    fn press(&mut self, what: &Do, press: &Press) -> Result<(), Words>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_action_keeps_its_name_and_differs_from_others() {
        let open = |app: &str| Do::new("open", "program", serde_json::json!({ "app": app }));
        assert_eq!(open("a").id(), open("a").id());
        assert_ne!(open("a").id(), open("b").id());
        let saved = serde_json::to_string(&open("a")).unwrap();
        assert_eq!(
            serde_json::from_str::<Do>(&saved).unwrap().id(),
            open("a").id()
        );
    }

    #[test]
    fn every_picture_has_a_name_to_be_read() {
        for symbol in SYMBOLS {
            assert!(matches!(symbol_name(symbol), Words::Said(..)), "{symbol}");
        }
    }

    #[test]
    fn words_are_said_in_the_readers_language() {
        assert_eq!(say("Settings").spoken(Lang::De), "Einstellungen");
        assert_eq!(say("Settings").spoken(Lang::En), "Settings");
        assert_eq!(Words::Name("Settings".into()).spoken(Lang::De), "Settings");
    }
}
