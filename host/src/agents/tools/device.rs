//! The tools for the iPad's own settings, those of its page in the window
//! ([`crate::device_settings`]), and for the picture, which is this
//! computer's.

use eternal_wire::name;
use eternal_wire::v2::control::{
    COMMAND_CONTROL, COMMAND_WINDOWS, DEVICE_COMMAND_KEY, DEVICE_DRAWING_AREA, DEVICE_DRAWING_MODE,
    DEVICE_DRAW_WITH, DEVICE_FRAME_RATE, DEVICE_LIVE_NUMBERS, DEVICE_NAME, DEVICE_SCREEN_ON,
    DEVICE_TOUCH, DRAW_FINGER, DRAW_PENCIL, MAX_NAME_LEN,
};
use serde_json::{json, Map, Value};

use super::{agent_never, plain_name, Outcome, Step};
use crate::picture::Picture;

/// What the iPad itself lets one choose, in percent.
pub(crate) const AREAS: std::ops::RangeInclusive<u8> = 20..=100;
const PICTURE: &str = "picture";
const PICTURES: [(Picture, &str); 3] = [
    (Picture::Automatic, "automatic"),
    (Picture::Sharper, "sharper"),
    (Picture::Smoother, "smoother"),
];

struct Setting {
    kind: u8,
    name: &'static str,
    about: &'static str,
    takes: Takes,
    /// It does nothing on a Mac.
    windows: bool,
}

enum Takes {
    Switch,
    Word(&'static [(u8, &'static str)]),
    Percent,
    Name,
    /// An agent may see it, not change it.
    Nothing,
}

/// The name last, as it is how an agent calls the device.
const SETTINGS: [Setting; 9] = [
    Setting {
        kind: DEVICE_SCREEN_ON,
        name: "keep_screen_on",
        about: "The device's screen stays on while the computer is used.",
        takes: Takes::Switch,
        windows: false,
    },
    Setting {
        kind: DEVICE_DRAW_WITH,
        name: "draw_with",
        about: "For the graphics tablet.",
        takes: Takes::Word(&[(DRAW_PENCIL, "pencil"), (DRAW_FINGER, "finger")]),
        windows: true,
    },
    Setting {
        kind: DEVICE_DRAWING_AREA,
        name: "drawing_area",
        about: "How much of the device the graphics tablet uses, in percent.",
        takes: Takes::Percent,
        windows: true,
    },
    Setting {
        kind: DEVICE_FRAME_RATE,
        name: "frame_rate",
        about: "The most pictures a second the device shows. automatic is right for most people.",
        takes: Takes::Word(&[(0, "automatic"), (30, "30"), (60, "60"), (120, "120")]),
        windows: false,
    },
    Setting {
        kind: DEVICE_LIVE_NUMBERS,
        name: "live_numbers",
        about: "Shows how well the picture gets through in a corner of the device's screen.",
        takes: Takes::Switch,
        windows: false,
    },
    Setting {
        kind: DEVICE_COMMAND_KEY,
        name: "command_key",
        about: "What the command key of a keyboard at the device does on this PC.",
        takes: Takes::Word(&[(COMMAND_CONTROL, "ctrl"), (COMMAND_WINDOWS, "windows")]),
        windows: true,
    },
    Setting {
        kind: DEVICE_TOUCH,
        name: "touch",
        about: "",
        takes: Takes::Nothing,
        windows: false,
    },
    Setting {
        kind: DEVICE_DRAWING_MODE,
        name: "drawing_mode",
        about: "",
        takes: Takes::Nothing,
        windows: true,
    },
    Setting {
        kind: DEVICE_NAME,
        name: "name",
        about: "What the device is called.",
        takes: Takes::Name,
        windows: false,
    },
];

fn setting(kind: u8) -> Option<&'static Setting> {
    SETTINGS.iter().find(|setting| setting.kind == kind)
}

fn changeable() -> impl Iterator<Item = &'static Setting> {
    let settings = SETTINGS.iter();
    settings.filter(|setting| !matches!(setting.takes, Takes::Nothing))
}

/// Whether an agent may change the setting `kind` on this computer.
pub(crate) fn may_be_set(kind: u8, windows: bool) -> bool {
    changeable().any(|setting| setting.kind == kind && (windows || !setting.windows))
}

pub(super) fn name(kind: u8) -> &'static str {
    setting(kind).map_or("", |setting| setting.name)
}

pub(crate) fn picture_word(picture: Option<Picture>) -> &'static str {
    let known = PICTURES.iter().find(|(known, _)| Some(*known) == picture);
    known.map_or("own_numbers", |(_, word)| word)
}

impl Setting {
    fn schema(&self) -> Value {
        let mut schema = match self.takes {
            Takes::Switch => json!({"type": "boolean"}),
            Takes::Word(words) => {
                let words: Vec<_> = words.iter().map(|(_, word)| *word).collect();
                json!({"type": "string", "enum": words})
            }
            Takes::Percent => {
                json!({"type": "integer", "minimum": AREAS.start(), "maximum": AREAS.end()})
            }
            Takes::Name => {
                json!({"type": "string", "minLength": 1, "maxLength": name::MAX_CHARS})
            }
            Takes::Nothing => Value::Null,
        };
        schema["description"] = self.about.into();
        schema
    }

    fn said(&self, value: &[u8]) -> Option<Value> {
        let first = value.first().copied();
        Some(match self.takes {
            Takes::Switch | Takes::Nothing => (first? != 0).into(),
            Takes::Word(words) => {
                let word = words.iter().find(|(known, _)| Some(*known) == first)?;
                word.1.into()
            }
            Takes::Percent => first?.into(),
            Takes::Name => plain_name(std::str::from_utf8(value).ok()?).into(),
        })
    }

    fn value(&self, asked: &Value) -> Result<Vec<u8>, String> {
        let name = self.name;
        let word = || asked.as_str();
        match self.takes {
            Takes::Switch => {
                let on = asked.as_bool();
                on.map(|on| vec![on.into()])
                    .ok_or_else(|| format!("{name} is true or false."))
            }
            Takes::Word(words) => {
                let found = words.iter().find(|(_, known)| word() == Some(known));
                found.map(|(value, _)| vec![*value]).ok_or_else(|| {
                    let words: Vec<_> = words.iter().map(|(_, word)| *word).collect();
                    format!("{name} is one of {}.", words.join(", "))
                })
            }
            Takes::Percent => {
                let area = asked.as_u64().and_then(|area| u8::try_from(area).ok());
                let area = area.filter(|area| AREAS.contains(area));
                area.map(|area| vec![area]).ok_or_else(|| {
                    format!(
                        "{name} is a number from {} to {}.",
                        AREAS.start(),
                        AREAS.end()
                    )
                })
            }
            Takes::Name => {
                let typed = word().unwrap_or_default();
                let typed = name::clean(&plain_name(typed), Some(MAX_NAME_LEN));
                let named = !typed.is_empty();
                named
                    .then(|| typed.into_bytes())
                    .ok_or_else(|| format!("{name} is a text of 1 to {} letters.", name::MAX_CHARS))
            }
            Takes::Nothing => Err(format!(
                "{name} can be seen, not changed. {}",
                agent_never!()
            )),
        }
    }
}

pub(super) fn list() -> [Value; 2] {
    let device = json!({"type": "string", "description": "The device's name, as get_status or get_device_settings says it."});
    let words = PICTURES.map(|(_, word)| word);
    let mut changes = Map::new();
    changes.insert("device".into(), device.clone());
    changes.insert(PICTURE.into(), json!({"type": "string", "enum": words, "description": "What the picture is best at. It is this computer's own setting, so it can be changed while the device is away. smoother is for video and games, sharper for text."}));
    changes.extend(changeable().map(|setting| (setting.name.to_owned(), setting.schema())));
    [
        json!({
            "name": "get_device_settings",
            "title": "See the device's own settings",
            "description": "The settings of the iPad or iPhone itself: its name, whether its screen stays on, drawing, frame rate, live numbers. While it is away, how they were last.",
            "inputSchema": {
                "type": "object",
                "properties": {"device": device},
                "additionalProperties": false,
            },
            "annotations": super::looks(),
        }),
        json!({
            "name": "change_device_settings",
            "title": "Change the device's own settings",
            "description": "Changes one or more of the settings get_device_settings shows. Leave out what should stay. While the device is away only the picture can be changed. The size of text is a setting of change_screen.",
            "inputSchema": {
                "type": "object",
                "properties": changes,
                "required": ["device"],
                "minProperties": 2,
                "additionalProperties": false,
            },
            "annotations": super::changes(true),
        }),
    ]
}

pub(super) fn named(given: &Map<String, Value>) -> Result<Option<String>, String> {
    let device = given.get("device");
    let wrong = "device is the name of an iPad or iPhone, as get_status says it.";
    let text = |device: &Value| device.as_str().map(String::from).ok_or(wrong.to_owned());
    device.map(text).transpose()
}

pub(super) fn steps(given: &Map<String, Value>) -> Result<Vec<Step>, String> {
    let names = || {
        let names = changeable().map(|setting| setting.name);
        [PICTURE]
            .into_iter()
            .chain(names)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let known = |name: &str| {
        ["device", PICTURE].contains(&name) || SETTINGS.iter().any(|setting| setting.name == name)
    };
    if !given.keys().all(|name| known(name)) {
        let never = agent_never!();
        return Err(format!("Only these can be changed: {}. {never}", names()));
    }
    let mut steps = Vec::new();
    if let Some(asked) = given.get(PICTURE) {
        let found = PICTURES
            .iter()
            .find(|(_, word)| asked.as_str() == Some(word));
        let words = PICTURES.map(|(_, word)| word).join(", ");
        let (picture, _) = found.ok_or_else(|| format!("{PICTURE} is one of {words}."))?;
        steps.push(Step::Picture(*picture));
    }
    for setting in &SETTINGS {
        if let Some(asked) = given.get(setting.name) {
            steps.push(Step::Device {
                setting: setting.kind,
                value: setting.value(asked)?,
            });
        }
    }
    if steps.is_empty() {
        return Err(format!("Name what to change: {}.", names()));
    }
    Ok(steps)
}

/// The settings `known`, by kind. Those that do nothing here are left out.
pub(crate) fn settings<'a>(
    known: impl Iterator<Item = (u8, &'a [u8])>,
    windows: bool,
) -> Map<String, Value> {
    let said = known.filter_map(|(kind, value)| {
        let setting = setting(kind).filter(|setting| windows || !setting.windows)?;
        let name = match setting.takes {
            Takes::Name => "name_chosen_by_a_person",
            _ => setting.name,
        };
        Some((name.to_owned(), setting.said(value)?))
    });
    said.collect()
}

pub(super) fn asked(setting_: u8, value: &[u8]) -> Value {
    let setting = setting(setting_);
    setting.and_then(|setting| setting.said(value)).into()
}

pub(super) fn note(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::NotPossibleNow => "The device doesn't have this setting now.",
        Outcome::DidNotHappen => {
            "The device didn't take it. get_device_settings says how it is now."
        }
        Outcome::StillChanging => {
            "The device hasn't answered yet. Call get_device_settings in a moment."
        }
        _ => "",
    }
}
