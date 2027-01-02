//! The tools for the buttons on the iPad: what an agent reads of them, and
//! the changes it can ask for.
//!
//! What a new button does comes from the app's own list and nowhere else: an
//! agent names one by its id, never a program's path, an address or keys.

use eternal_wire::name;
use icu_normalizer::ComposingNormalizerBorrowed;
use serde_json::{json, Map, Value};

use super::{agent_never, names, words, NAMES};
use crate::deck::book::Change;
use crate::deck::source::{Do, Group, Offer, Words, SYMBOLS};
use crate::deck::{ButtonView, Rearranged, View};
use crate::i18n::{self, Lang};

/// In one request, which is one line of the list with one Undo.
const AT_ONCE: usize = 12;
/// Offers in one answer. A computer can have hundreds of programs.
const FOUND: usize = 40;
/// Gives a button its action's own picture back.
const OWN: &str = "own";
/// The pictures of the buttons a person has to know at a glance.
const ONLY_THEIRS: [&str; 3] = ["microphone", "record", "live"];
/// What an action can touch: [`Do::touches`], without the microphone.
const TOUCHES: [&str; 6] = ["program", "folder", "sound", "music", "keyboard", "obs"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rearrange {
    Add {
        actions: Vec<String>,
        place: Place,
    },
    Change {
        button: u32,
        /// Empty: the action's own.
        name: Option<String>,
        picture: Option<String>,
    },
    Move {
        buttons: Vec<u32>,
        page: u32,
        at: usize,
    },
    Remove {
        buttons: Vec<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// The first page with room, or a new one.
    Anywhere,
    New,
    At {
        page: u32,
        at: usize,
    },
}

/// Which offers an agent looks for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Search {
    words: String,
    touches: Option<String>,
}

pub(super) fn list() -> [Value; 6] {
    let ids = json!({
        "type": "array",
        "items": {"type": "integer"},
        "minItems": 1,
        "maxItems": AT_ONCE,
        "uniqueItems": true,
        "description": "The buttons' ids, from get_buttons.",
    });
    let position = json!({
        "type": "integer",
        "minimum": 1,
        "description": "The place on the page, 1 for the first. Without it they come last.",
    });
    let pictures = pictures();
    [
        json!({
            "name": "get_buttons",
            "title": "See the buttons",
            "description": "The pages of buttons this computer puts on the iPad or iPhone, in their order, with the name of each button and what it touches.",
            "inputSchema": super::nothing(),
            "annotations": super::looks(),
        }),
        json!({
            "name": "find_actions",
            "title": "Find what a button can do",
            "description": format!("What can be put on a button: programs and folders of this computer, sound, music, shortcuts, OBS. Gives an id for add_button and, in one word, what each touches. At most {FOUND} in one answer, so search by name. Web pages and own shortcuts are added by the person in the app."),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "search": {"type": "string", "description": "Words of its name."},
                    "touches": {"type": "string", "enum": TOUCHES},
                },
                "additionalProperties": false,
            },
            "annotations": super::looks(),
        }),
        json!({
            "name": "add_button",
            "title": "Add buttons",
            "description": format!("Adds one or more buttons, up to {AT_ONCE} at once. A page has room for 12 small ones; the volume takes the room of 2 and the music player of 3. Without page and new_page they go where there is room. Several buttons for one purpose are best added with one call: the person can then undo them together."),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "actions": {
                        "type": "array",
                        "items": {"type": "string"},
                        "minItems": 1,
                        "maxItems": AT_ONCE,
                        "description": "Ids from find_actions, in the order the buttons shall have.",
                    },
                    "page": {"type": "integer", "description": "The page's id, from get_buttons."},
                    "position": position,
                    "new_page": {"type": "boolean", "description": "Puts them on a page of their own."},
                },
                "required": ["actions"],
                "additionalProperties": false,
            },
            "annotations": super::changes(false),
        }),
        json!({
            "name": "change_button",
            "title": "Change a button's name or picture",
            "description": "Gives a button another name or picture. What it does stays. Buttons for a microphone, and those that record or go live, keep their name and picture, and no other gets one that looks like theirs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "button": {"type": "integer", "description": "The button's id, from get_buttons."},
                    "name": {"type": "string", "maxLength": name::MAX_CHARS, "description": concat!(names::of_these!(), " An empty one gives it its own name back.")},
                    "picture": {"type": "string", "enum": pictures, "description": "own gives it its own picture back."},
                },
                "required": ["button"],
                "minProperties": 2,
                "additionalProperties": false,
            },
            "annotations": super::changes(true),
        }),
        json!({
            "name": "move_button",
            "title": "Move buttons",
            "description": "Moves one or more buttons to a page, side by side in the order given.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "buttons": ids,
                    "page": {"type": "integer", "description": "The page's id, from get_buttons."},
                    "position": position,
                },
                "required": ["buttons", "page"],
                "additionalProperties": false,
            },
            "annotations": super::changes(true),
        }),
        json!({
            "name": "remove_button",
            "title": "Remove buttons",
            "description": "Takes buttons off their pages. undo_change brings them back, with new ids. Buttons for a microphone, and those that record or go live, are removed only by the person.",
            "inputSchema": {
                "type": "object",
                "properties": {"buttons": ids},
                "required": ["buttons"],
                "additionalProperties": false,
            },
            "annotations": super::changes(false),
        }),
    ]
}

// ── What an agent asks ──────────────────────────────────────────────────────

pub(super) fn search(given: &Map<String, Value>) -> Result<Search, String> {
    super::only(given, &["search", "touches"])?;
    let touches = text(given, "touches")?;
    if touches.is_some_and(|word| !TOUCHES.contains(&word)) {
        return Err(format!("touches is one of {}.", TOUCHES.join(", ")));
    }
    Ok(Search {
        words: text(given, "search")?.unwrap_or_default().to_lowercase(),
        touches: touches.map(String::from),
    })
}

pub(super) fn add(given: &Map<String, Value>) -> Result<Rearrange, String> {
    super::only(given, &["actions", "page", "position", "new_page"])?;
    let wrong = || format!("actions is a list of 1 to {AT_ONCE} ids from find_actions.");
    let actions = given.get("actions").and_then(Value::as_array);
    let actions = actions.filter(|actions| (1..=AT_ONCE).contains(&actions.len()));
    let actions = actions.ok_or_else(wrong)?.iter();
    let actions: Option<Vec<_>> = actions.map(|id| id.as_str().map(String::from)).collect();
    let page = number(given, "page")?;
    let new = match given.get("new_page") {
        None => false,
        Some(new) => new.as_bool().ok_or("new_page is true or false.")?,
    };
    let place = match (page, new) {
        (Some(_), true) => return Err("Give page or new_page, not both.".into()),
        (Some(page), false) => Place::At {
            page,
            at: position(given)?,
        },
        _ if given.contains_key("position") => {
            return Err("position is a place on a page: give page too.".into())
        }
        (None, true) => Place::New,
        (None, false) => Place::Anywhere,
    };
    Ok(Rearrange::Add {
        actions: actions.ok_or_else(wrong)?,
        place,
    })
}

pub(super) fn change(given: &Map<String, Value>) -> Result<Rearrange, String> {
    super::only(given, &["button", "name", "picture"])?;
    let button = number(given, "button")?.ok_or("Give the button's id, from get_buttons.")?;
    // In one way, of the several there are to write é.
    let composed = |typed| ComposingNormalizerBorrowed::new_nfc().normalize(typed);
    let typed = text(given, "name")?.map(composed);
    let typed = typed.as_deref();
    if typed.is_some_and(|typed| typed.chars().count() > name::MAX_CHARS) {
        return Err(format!("A name has at most {} letters.", name::MAX_CHARS));
    }
    let name = typed.map(|typed| name::clean(typed, None));
    if name.as_deref() == Some("") && typed != Some("") {
        return Err(
            "Nobody could see this name. An empty one gives the button its own name back.".into(),
        );
    }
    if let Some(why) = name.as_deref().and_then(names::refused) {
        return Err(why);
    }
    let picture = text(given, "picture")?;
    if picture.is_some_and(|picture| ONLY_THEIRS.contains(&picture)) {
        return Err("This picture is only for a button for a microphone, or one that records or goes live, so that nobody mistakes another for it. Nothing was changed. The person can choose it in the app.".into());
    }
    if picture.is_some_and(|picture| !pictures().contains(&picture)) {
        return Err(format!("picture is one of {}.", pictures().join(", ")));
    }
    if name.is_none() && picture.is_none() {
        return Err("Give a name, a picture or both.".into());
    }
    Ok(Rearrange::Change {
        button,
        name,
        picture: picture.map(String::from),
    })
}

pub(super) fn moves(given: &Map<String, Value>) -> Result<Rearrange, String> {
    super::only(given, &["buttons", "page", "position"])?;
    Ok(Rearrange::Move {
        buttons: buttons(given)?,
        page: number(given, "page")?.ok_or("Give the page's id, from get_buttons.")?,
        at: position(given)?,
    })
}

pub(super) fn remove(given: &Map<String, Value>) -> Result<Rearrange, String> {
    super::only(given, &["buttons"])?;
    Ok(Rearrange::Remove {
        buttons: buttons(given)?,
    })
}

fn pictures() -> Vec<&'static str> {
    let free = SYMBOLS
        .into_iter()
        .filter(|picture| !ONLY_THEIRS.contains(picture));
    free.chain([OWN]).collect()
}

fn buttons(given: &Map<String, Value>) -> Result<Vec<u32>, String> {
    let wrong = || format!("buttons is a list of 1 to {AT_ONCE} ids from get_buttons, each once.");
    let ids = given
        .get("buttons")
        .and_then(Value::as_array)
        .ok_or_else(wrong)?;
    let ids: Option<Vec<_>> = ids.iter().map(id).collect();
    let ids = ids.ok_or_else(wrong)?;
    let twice = (1..ids.len()).any(|at| ids[..at].contains(&ids[at]));
    let fits = (1..=AT_ONCE).contains(&ids.len()) && !twice;
    fits.then_some(ids).ok_or_else(wrong)
}

fn id(value: &Value) -> Option<u32> {
    value.as_u64()?.try_into().ok()
}

fn number(given: &Map<String, Value>, name: &str) -> Result<Option<u32>, String> {
    let value = given.get(name);
    let wrong = || format!("{name} is a number from get_buttons.");
    value.map(|value| id(value).ok_or_else(wrong)).transpose()
}

/// Counted from 0, and the end if there is none.
fn position(given: &Map<String, Value>) -> Result<usize, String> {
    let Some(position) = given.get("position") else {
        return Ok(usize::MAX);
    };
    let position = id(position).and_then(|position| position.checked_sub(1));
    let position = position.ok_or("position is 1 for the first place, 2 for the next.")?;
    Ok(position as usize)
}

fn text<'a>(given: &'a Map<String, Value>, name: &str) -> Result<Option<&'a str>, String> {
    let value = given.get(name);
    let wrong = || format!("{name} is a text.");
    value
        .map(|value| value.as_str().ok_or_else(wrong))
        .transpose()
}

impl Rearrange {
    /// How many buttons it is about.
    pub fn count(&self) -> usize {
        match self {
            Self::Add { actions, .. } => actions.len(),
            Self::Change { .. } => 1,
            Self::Move { buttons, .. } | Self::Remove { buttons } => buttons.len(),
        }
    }

    /// The change it stands for. Of several the first that has room.
    pub(crate) fn changes(&self, view: &View) -> Result<Vec<Change>, String> {
        let one = |change| Ok(vec![change]);
        match self {
            Self::Add { actions, place } => {
                let what: Result<Vec<_>, _> = actions.iter().map(|id| find(view, id)).collect();
                let what = what?;
                let on = |page, at: usize| {
                    let add = |(n, what): (usize, &Do)| Change::Add {
                        page,
                        at: at.saturating_add(n),
                        what: what.clone(),
                    };
                    Change::Several(what.iter().enumerate().map(add).collect())
                };
                let new = Change::AddPageWith { what: what.clone() };
                match place {
                    Place::New => one(new),
                    Place::At { page, at } => one(on(*page, *at)),
                    Place::Anywhere => {
                        let pages = view.pages.iter().map(|page| on(page.id, usize::MAX));
                        Ok(pages.chain([new]).collect())
                    }
                }
            }
            Self::Change {
                button,
                name,
                picture,
            } => {
                let found = all(view).find(|other| other.id == *button);
                let found = found.ok_or_else(|| gone("button"))?;
                if keeps_its_face(&found.what) {
                    return Err("This button is for a microphone, or it records or goes live. It keeps its own name and picture, so that nobody mistakes it for another. Nothing was changed.".into());
                }
                let theirs = all(view).filter(|other| keeps_its_face(&other.what));
                let mut theirs = theirs.map(|other| other.name.spoken(i18n::active()));
                let beside = |name| theirs.find_map(|other| names::refused_beside(name, &other));
                if let Some(why) = name.as_deref().and_then(beside) {
                    return Err(why);
                }
                let button = *button;
                let name = name.clone().map(|name| Change::Name {
                    button,
                    name: Some(name),
                });
                let picture = picture.clone().map(|picture| Change::Picture {
                    button,
                    picture: Some(picture).filter(|picture| picture != OWN),
                });
                one(Change::Several(name.into_iter().chain(picture).collect()))
            }
            Self::Move { buttons, page, at } => one(Change::Gather {
                buttons: buttons.clone(),
                page: *page,
                at: *at,
            }),
            Self::Remove { buttons } => {
                let mut named = all(view).filter(|other| buttons.contains(&other.id));
                if named.any(|other| keeps_its_face(&other.what)) {
                    return Err("One of these buttons is for a microphone, or it records or goes live. Only the person can remove it, in the app. Nothing was changed.".into());
                }
                let remove = |button: &u32| Change::Remove { button: *button };
                one(Change::Several(buttons.iter().map(remove).collect()))
            }
        }
    }
}

pub(crate) fn gone(what: &str) -> String {
    format!(
        "There is no such {what} any more. get_buttons says what there is. Nothing was changed."
    )
}

fn all(view: &View) -> impl Iterator<Item = &ButtonView> {
    view.pages.iter().flat_map(|page| &page.buttons)
}

/// Whether `what` has put a button on the pages that only the person takes
/// away.
pub(crate) fn only_the_person(what: &Rearranged) -> bool {
    what.buttons.iter().any(|changed| {
        let new = changed.after.as_ref().filter(|_| changed.before.is_none());
        !changed.settled && new.is_some_and(|new| keeps_its_face(&new.button.what))
    })
}

/// A person has to know this one at a glance.
fn keeps_its_face(what: &Do) -> bool {
    let on_air = what.by == "obs"
        && matches!(
            what.what.as_str(),
            "record" | "live" | "replay_buffer" | "save_replay"
        );
    on_air || what.touches() == "microphone"
}

/// What an agent may put on a button.
fn offers(view: &View) -> impl Iterator<Item = (&Group, &Offer)> {
    let offers = view.groups.iter();
    offers
        .flat_map(|group| group.offers.iter().map(move |offer| (group, offer)))
        .filter(|(_, offer)| TOUCHES.contains(&offer.what.touches()))
}

fn find(view: &View, id: &str) -> Result<Do, String> {
    let mut offers = offers(view).map(|(_, offer)| offer);
    let found = offers.find(|offer| offer.what.id() == id);
    found.map(|offer| offer.what.clone()).ok_or_else(|| {
        format!("An action isn't in EternalMonitor's list, so nothing was added. Take the ids from find_actions as they are. {}", agent_never!())
    })
}

// ── What an agent hears ─────────────────────────────────────────────────────

pub(crate) fn pages(view: &View) -> Value {
    let button = |button: &ButtonView| {
        let mut said = json!({"id": button.id, "touches": button.what.touches()});
        let action = place(&button.what).unwrap_or_else(|| button.action.clone());
        if button.renamed {
            words(&mut said, "name", &button.name, true);
            words(&mut said, "action", &action, false);
        } else {
            words(&mut said, "name", &action, false);
        }
        if button.what.by != "open" {
            said["does"] = button.does.spoken(i18n::active()).into();
        }
        said["picture"] = match button.picture {
            Some(_) => OWN.into(),
            None => button.symbol.as_str().into(),
        };
        if keeps_its_face(&button.what) {
            said["only_the_person_can_change_or_remove_it"] = true.into();
        }
        said
    };
    let pages = view.pages.iter().map(|page| {
        let buttons: Vec<_> = page.buttons.iter().map(button).collect();
        json!({"page": page.id, "buttons": buttons})
    });
    json!({"pages": pages.collect::<Vec<_>>(), "note": NAMES})
}

/// How an agent hears of a folder or web page that the person has chosen: not
/// where it is on a network, nor on the network at home.
fn place(what: &Do) -> Option<Words> {
    match (what.by.as_str(), what.what.as_str()) {
        ("open", "folder") => {
            let path = what.text("path")?;
            let last = path.split(['/', '\\']).rfind(|part| !part.is_empty());
            Some(Words::Name(last.unwrap_or(path).into()))
        }
        ("open", "web") => {
            let host = what.page_host()?;
            let name = match host.starts_with('[') {
                true => host,
                false => host.split(':').next().unwrap_or(host),
            };
            Some(match is_at_home(name) {
                true => Words::Name("a page in the home network".into()),
                false => Words::Name(name.into()),
            })
        }
        _ => None,
    }
}

/// A number, or a name only a network of one's own knows.
fn is_at_home(host: &str) -> bool {
    const OWN: [&str; 7] = [
        "local", "lan", "home", "arpa", "internal", "intranet", "private",
    ];
    let host = host.trim_end_matches('.').to_lowercase();
    let last = host.rsplit('.').next().unwrap_or(&host);
    // No name ends in a part that begins with a digit.
    host.starts_with('[')
        || !host.contains('.')
        || last.starts_with(|c: char| c.is_ascii_digit())
        || OWN.contains(&last)
        || host.ends_with("fritz.box")
}

pub(crate) fn found(view: &View, search: &Search) -> Value {
    let lang = i18n::active();
    let mut found: Vec<_> = offers(view)
        .filter(|(_, offer)| {
            let touches = search.touches.as_ref();
            touches.is_none_or(|touches| touches == offer.what.touches())
        })
        .filter(|(group, offer)| {
            let name = &offer.face.name;
            let about = [
                name.spoken(lang),
                name.spoken(Lang::En),
                group.name.spoken(lang),
                group.name.spoken(Lang::En),
                offer.what.touches().into(),
            ];
            let about = about.join("\n").to_lowercase();
            search
                .words
                .split_whitespace()
                .all(|word| about.contains(word))
        })
        .map(|(_, offer)| {
            let mut said = json!({"id": offer.what.id(), "touches": offer.what.touches()});
            words(&mut said, "name", &offer.face.name, false);
            said
        })
        .collect();
    let all = found.len();
    found.truncate(FOUND);
    let mut said = json!({
        "actions": found,
        "note": NAMES,
    });
    if all > FOUND {
        said["not_shown"] = (all - FOUND).into();
    }
    if view.groups.iter().any(|group| group.searching) {
        said["still_looking_for_programs"] = true.into();
    }
    let obs = view.groups.iter().find(|group| group.id == "obs");
    if let Some(why) = obs.and_then(|group| group.note.as_ref()) {
        said["obs"] = why.spoken(Lang::En).into();
    }
    said
}
