//! The pages and their buttons, and the file they are in.
//!
//! `deck.json` lies beside settings.json. It holds nothing but what someone
//! chose: what a button does is named, never how, so the same file can one
//! day come from someone else. What a later version adds to it survives a
//! change made in this one.

use std::path::{Path, PathBuf};

use eternal_wire::name;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use tracing::warn;

use super::grid::Grid;
use super::pencil::{self, Ring};
use super::source::{Do, Form, SYMBOLS};
use super::Rearranged;

pub(crate) const FILE: &str = "deck.json";
const VERSION: u32 = 1;

/// The default grid and the cell budget for a page.
pub const COLUMNS: usize = 3;
pub const ROWS: usize = 4;
const MOST_PAGES: usize = 20;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Button {
    pub id: u32,
    /// Only on a fixed page. Older readers keep using the buttons in order.
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub slot: Option<usize>,
    /// Another name than the action's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Another picture than the action's own: one of [`SYMBOLS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    #[serde(rename = "do")]
    pub what: Do,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl Button {
    pub(super) fn new(id: u32, what: Do) -> Self {
        Self {
            id,
            slot: None,
            name: None,
            picture: None,
            what,
            rest: Map::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub id: u32,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub grid: Option<Grid>,
    pub buttons: Vec<Button>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// A malformed optional layout shouldn't cost the user the entire Deck.
fn optional<'de, D: Deserializer<'de>, T: serde::de::DeserializeOwned>(
    value: D,
) -> Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(value)?).ok())
}

impl Page {
    fn holds(&self) -> bool {
        rows(self.buttons.iter().map(|button| Form::of(&button.what))) <= ROWS
    }
}

/// How many rows of [`COLUMNS`] the forms take, one after the other. One
/// that doesn't fit beside the last starts the next row.
fn rows(forms: impl Iterator<Item = Form>) -> usize {
    Grid::sequential(forms.map(Form::width))
        .last()
        .map_or(0, |slot| slot / COLUMNS + 1)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Book {
    version: u32,
    /// The next button or page gets this number. Never used twice, so a
    /// press meant for a button that is gone reaches no other.
    next: u32,
    pub pages: Vec<Page>,
    /// The Pencil's menu. None until [`Self::with_ring`], and to an earlier
    /// version it is one of the things it doesn't know.
    #[serde(
        rename = "pencil",
        default,
        deserialize_with = "ring",
        skip_serializing_if = "Option::is_none"
    )]
    ring: Option<Ring>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

/// What can't be read as a ring costs nobody the pages beside it.
fn ring<'de, D: Deserializer<'de>>(saved: D) -> Result<Option<Ring>, D::Error> {
    Value::deserialize(saved).map(Ring::read)
}

/// One change to the pages, whoever makes it.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Grid {
        page: u32,
        grid: Option<Grid>,
    },
    AddAt {
        page: u32,
        slot: usize,
        what: Do,
    },
    /// Exchange only with the named neighbour. A stale drop can't move
    /// a different button that arrived there in the meantime.
    Pin {
        button: u32,
        page: u32,
        slot: usize,
        swap: Option<u32>,
    },
    /// Puts a button on `page`, before the one at `at`.
    Add {
        page: u32,
        at: usize,
        what: Do,
    },
    Move {
        button: u32,
        page: u32,
        at: usize,
    },
    Remove {
        button: u32,
    },
    /// `None` gives the action's own name back.
    Name {
        button: u32,
        name: Option<String>,
    },
    Picture {
        button: u32,
        picture: Option<String>,
    },
    AddPage,
    /// On a new page of their own, or as many as it takes.
    AddPageWith {
        what: Vec<Do>,
    },
    /// With the buttons on it.
    RemovePage {
        page: u32,
    },
    /// Puts them on `page` in this order, where the first of them is at `at`.
    Gather {
        buttons: Vec<u32>,
        page: u32,
        at: usize,
    },
    /// All of them or none.
    Several(Vec<Change>),
    Undo,
}

impl Change {
    /// The buttons it names, wherever they are.
    fn names(&self) -> Vec<u32> {
        match self {
            Self::Pin { button, swap, .. } => std::iter::once(*button).chain(*swap).collect(),
            Self::Move { button, .. }
            | Self::Remove { button }
            | Self::Name { button, .. }
            | Self::Picture { button, .. } => vec![*button],
            Self::Gather { buttons, .. } => buttons.clone(),
            Self::Several(changes) => changes.iter().flat_map(Self::names).collect(),
            _ => Vec::new(),
        }
    }
}

/// A button and where it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    pub page: u32,
    pub at: usize,
    pub button: Button,
    /// What it was called, its action's own name included.
    #[serde(default)]
    pub name: String,
}

/// What became of one button.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Changed {
    pub button: u32,
    /// `None`: it is new.
    pub before: Option<Placed>,
    /// `None`: it is gone.
    pub after: Option<Placed>,
    /// Someone has changed it since, so it stays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub settled: bool,
}

impl Changed {
    /// Only its name or picture is another.
    fn stayed(&self) -> bool {
        let place =
            |placed: &Option<Placed>| placed.as_ref().map(|p| (p.page, p.at, p.button.slot));
        self.before.is_some() && place(&self.before) == place(&self.after)
    }
}

/// The pages after something was taken back.
pub(crate) struct Back {
    pub book: Book,
    /// Buttons that are there again have a new number: their old one, and
    /// that.
    pub numbers: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The button or page isn't there any more.
    Gone,
    PageFull,
    NoRoom,
    TooManyPages,
    LastPage,
    NothingToUndo,
    UnknownPicture,
    /// The Pencil's menu has as many actions as it can.
    RingFull,
    /// It has as few.
    RingSmallest,
}

impl Book {
    pub fn new(first: Vec<Do>) -> Self {
        let mut book = Self {
            version: VERSION,
            next: 1,
            pages: Vec::new(),
            ring: None,
            rest: Map::new(),
        };
        // It is empty, so there is room.
        let _ = book.add_page_with(first);
        book
    }

    fn number(&mut self) -> u32 {
        self.next += 1;
        self.next - 1
    }

    /// With the first actions in the Pencil's menu, if it has none yet.
    pub fn with_ring(mut self) -> Self {
        if self.ring.is_none() {
            self.ring = Some(Ring::new(|| self.number()));
        }
        self
    }

    pub fn change_ring(&mut self, change: pencil::Change) -> Result<(), Refused> {
        let mut ring = self.ring.take().ok_or(Refused::Gone)?;
        let done = ring.change(change, || self.number());
        self.ring = Some(ring);
        done
    }

    /// The actions of the Pencil's menu, clockwise from the top.
    pub fn places(&self) -> impl Iterator<Item = &Button> {
        self.ring.iter().flat_map(|ring| &ring.places)
    }

    /// Takes the pages of `before` back. The numbers go on from here, and
    /// the Pencil's menu stays as it is.
    pub fn go_back(&mut self, before: Self) {
        let (next, ring) = (self.next, self.ring.take());
        *self = before;
        (self.next, self.ring) = (next, ring);
    }

    /// Those on the pages.
    pub fn buttons(&self) -> impl Iterator<Item = &Button> {
        self.pages.iter().flat_map(|page| &page.buttons)
    }

    /// Those on the pages and in the Pencil's menu.
    pub fn all(&self) -> impl Iterator<Item = &Button> {
        self.buttons().chain(self.places())
    }

    pub fn button(&self, id: u32) -> Option<&Button> {
        self.buttons().find(|button| button.id == id)
    }

    pub fn placed(&self, id: u32) -> Option<Placed> {
        self.pages.iter().find_map(|page| {
            let at = page.buttons.iter().position(|button| button.id == id)?;
            Some(Placed {
                page: page.id,
                at,
                button: page.buttons[at].clone(),
                name: String::new(),
            })
        })
    }

    /// What `change` has made of the buttons of `before`: those it names, the
    /// new ones and those that went with their page.
    pub fn changed_by(&self, change: &Change, before: &Self) -> Vec<Changed> {
        let mut buttons = change.names();
        // An earlier change made by an agent must never undo a pin chosen
        // later by the user, including one made by resizing a whole page.
        buttons.extend(
            self.buttons()
                .filter_map(|b| (before.button(b.id)?.slot != b.slot).then_some(b.id)),
        );
        let there = before.buttons().chain(self.buttons()).map(|b| b.id);
        buttons
            .extend(there.filter(|id| self.button(*id).is_some() != before.button(*id).is_some()));
        buttons.sort_unstable();
        buttons.dedup();
        let changed = buttons.into_iter().map(|button| Changed {
            button,
            before: before.placed(button),
            after: self.placed(button),
            settled: false,
        });
        changed.collect()
    }

    /// The button is what `changed` made it, wherever on its page.
    pub fn is_as_left(&self, changed: &Changed) -> bool {
        let now = self.pages.iter().find_map(|page| {
            let mut buttons = page.buttons.iter();
            let button = buttons.find(|button| button.id == changed.button)?;
            Some((page.id, button))
        });
        let after = changed.after.as_ref();
        now == after.map(|after| (after.page, &after.button))
    }

    /// The buttons of `what` that still are as it left them.
    pub fn standing(&self, what: &Rearranged) -> Vec<Changed> {
        let stands = |changed: &&Changed| !changed.settled && self.is_as_left(changed);
        what.buttons.iter().filter(stands).cloned().collect()
    }

    /// With the buttons of [`Self::standing`] as they were before, all of them
    /// or none, and without the pages of `what` that are empty then.
    pub fn taken_back(&self, what: &Rearranged) -> Result<Back, Refused> {
        let changed = self.standing(what);
        if changed.is_empty() {
            return Err(Refused::NothingToUndo);
        }
        let mut after = self.clone();
        let mut put_back = Vec::new();
        let mut numbers = Vec::new();
        for change in &changed {
            // It keeps its place, whatever is beside it now.
            if let Some(before) = change.before.as_ref().filter(|_| change.stayed()) {
                *after.button_mut(change.button)? = before.button.clone();
                continue;
            }
            if change.after.is_some() {
                after.take(change.button)?;
            }
            let Some(mut before) = change.before.clone() else {
                continue;
            };
            // Another button can have got its number since, and a press can
            // still be on its way.
            if change.after.is_none() {
                before.button.id = after.number();
                numbers.push((change.button, before.button.id));
            }
            put_back.push(before);
        }
        put_back.sort_by_key(|placed| (placed.page, placed.at));
        for placed in put_back {
            after.put(placed.page, placed.at, placed.button)?;
        }
        after
            .pages
            .retain(|page| !what.pages.contains(&page.id) || !page.buttons.is_empty());
        if after.pages.is_empty() {
            return Err(Refused::LastPage);
        }
        Ok(Back {
            book: after,
            numbers,
        })
    }

    fn page(&mut self, id: u32) -> Result<&mut Page, Refused> {
        self.pages
            .iter_mut()
            .find(|page| page.id == id)
            .ok_or(Refused::Gone)
    }

    fn button_mut(&mut self, id: u32) -> Result<&mut Button, Refused> {
        self.pages
            .iter_mut()
            .flat_map(|page| &mut page.buttons)
            .find(|button| button.id == id)
            .ok_or(Refused::Gone)
    }

    fn put(&mut self, page: u32, at: usize, mut button: Button) -> Result<(), Refused> {
        let page = self.page(page)?;
        if let Some(grid) = page.grid {
            return page.insert_fixed(button, grid);
        }
        button.slot = None;
        page.buttons.insert(at.min(page.buttons.len()), button);
        page.holds().then_some(()).ok_or(Refused::PageFull)
    }

    fn add(&mut self, page: u32, at: usize, what: Do) -> Result<(), Refused> {
        let mut after = self.clone();
        let button = Button::new(after.number(), what);
        after.put(page, at, button)?;
        *self = after;
        Ok(())
    }

    fn add_page_with(&mut self, what: Vec<Do>) -> Result<(), Refused> {
        let mut page = self.add_page()?;
        for what in what {
            if self.add(page, usize::MAX, what.clone()) == Err(Refused::PageFull) {
                page = self.add_page()?;
                self.add(page, usize::MAX, what)?;
            }
        }
        Ok(())
    }

    fn add_page(&mut self) -> Result<u32, Refused> {
        if self.pages.len() >= MOST_PAGES {
            return Err(Refused::TooManyPages);
        }
        let id = self.number();
        self.pages.push(Page {
            id,
            grid: None,
            buttons: Vec::new(),
            rest: Map::new(),
        });
        Ok(id)
    }

    fn take(&mut self, id: u32) -> Result<Button, Refused> {
        let button = self.button(id).cloned().ok_or(Refused::Gone)?;
        for page in &mut self.pages {
            page.buttons.retain(|button| button.id != id);
        }
        Ok(button)
    }

    /// Makes the change, or leaves everything as it was. [`Change::Undo`] is
    /// for whoever keeps what was before.
    pub fn change(&mut self, change: Change) -> Result<(), Refused> {
        match change {
            Change::Grid { page, grid } => self.page(page)?.set_grid(grid),
            Change::AddAt { page, slot, what } => {
                let grid = self.page(page)?.grid.ok_or(Refused::Gone)?;
                let mut button = Button::new(self.next, what);
                button.slot = Some(slot);
                self.page(page)?.insert_fixed(button, grid)?;
                self.number();
                Ok(())
            }
            Change::Pin {
                button,
                page,
                slot,
                swap,
            } => {
                let mut after = self.clone();
                let grid = after.page(page)?.grid.ok_or(Refused::Gone)?;
                let old = after.placed(button).ok_or(Refused::Gone)?;
                let mut moved = after.take(button)?;
                if let Some(other) = swap {
                    let other_at = after.placed(other).ok_or(Refused::Gone)?;
                    if old.page != page
                        || other_at.page != page
                        || other_at.button.slot != Some(slot)
                    {
                        return Err(Refused::Gone);
                    }
                    let mut other = after.take(other)?;
                    other.slot = moved.slot;
                    after.page(page)?.insert_fixed(other, grid)?;
                }
                moved.slot = Some(slot);
                after.page(page)?.insert_fixed(moved, grid)?;
                *self = after;
                Ok(())
            }
            Change::Add { page, at, what } => self.add(page, at, what),
            Change::Move { button, page, at } => {
                // An older device knows only sequential indices. On a fixed
                // page don't turn a reorder into an unrelated pin change.
                if self.page(page)?.grid.is_some()
                    && self.placed(button).is_some_and(|p| p.page == page)
                {
                    return Err(Refused::NoRoom);
                }
                let mut after = self.clone();
                let mut button = after.take(button)?;
                button.slot = None;
                after.put(page, at, button)?;
                *self = after;
                Ok(())
            }
            Change::Remove { button } => self.take(button).map(drop),
            Change::Name { button, name } => {
                let name = name.map(|name| name::clean(&name, None));
                self.button_mut(button)?.name = name.filter(|name| !name.is_empty());
                Ok(())
            }
            Change::Picture { button, picture } => {
                if picture
                    .as_deref()
                    .is_some_and(|name| !SYMBOLS.contains(&name))
                {
                    return Err(Refused::UnknownPicture);
                }
                self.button_mut(button)?.picture = picture;
                Ok(())
            }
            Change::AddPage => self.add_page_with(Vec::new()),
            Change::AddPageWith { what } => {
                let mut after = self.clone();
                after.add_page_with(what)?;
                *self = after;
                Ok(())
            }
            Change::RemovePage { page } => {
                self.page(page)?;
                if self.pages.len() == 1 {
                    return Err(Refused::LastPage);
                }
                self.pages.retain(|other| other.id != page);
                Ok(())
            }
            Change::Gather { buttons, page, at } => {
                let mut after = self.clone();
                let taken: Result<Vec<_>, _> = buttons.into_iter().map(|b| after.take(b)).collect();
                let at = at.min(after.page(page)?.buttons.len());
                for (n, mut button) in taken?.into_iter().enumerate() {
                    button.slot = None;
                    after.put(page, at + n, button)?;
                }
                *self = after;
                Ok(())
            }
            Change::Several(changes) => {
                let mut after = self.clone();
                for change in changes {
                    after.change(change)?;
                }
                *self = after;
                Ok(())
            }
            Change::Undo => Err(Refused::NothingToUndo),
        }
    }
}

/// Where the pages are kept.
#[derive(Debug, Default)]
pub(crate) struct Shelf {
    path: Option<PathBuf>,
    /// A later version wrote the file. What this one makes of it stays in
    /// memory.
    keep_off: bool,
}

impl Shelf {
    pub fn at(folder: &Path) -> Self {
        Self {
            path: Some(folder.join(FILE)),
            keep_off: false,
        }
    }

    /// The pages in the file, unless there are none to read.
    pub fn read(&mut self) -> Option<Book> {
        let path = self.path.as_ref()?;
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(error) => {
                warn!(%error, "Could not read the deck's file; it stays as it is");
                self.keep_off = true;
                return None;
            }
        };
        #[derive(Deserialize)]
        struct Head {
            version: u32,
        }
        let version = serde_json::from_str::<Head>(&text).map(|head| head.version);
        if version.as_ref().is_ok_and(|version| *version > VERSION) {
            warn!(
                ?version,
                "The deck's file is from a later version; it stays as it is"
            );
            self.keep_off = true;
            return None;
        }
        match serde_json::from_str::<Book>(&text) {
            Ok(mut book) if !book.pages.is_empty() => {
                for page in &mut book.pages {
                    page.restore_grid();
                }
                Some(book)
            }
            read => {
                let error = read.err().map(|error| error.to_string());
                let aside = path.with_extension("damaged.json");
                warn!(error, "The deck's file can't be read; it is put aside");
                if std::fs::rename(path, aside).is_err() {
                    self.keep_off = true;
                }
                None
            }
        }
    }

    /// Writes beside the file and swaps, so that a crash leaves one of the
    /// two whole. False if the pages stay only in memory.
    pub fn write(&self, book: &Book) -> bool {
        let Some(path) = &self.path else {
            return true;
        };
        if self.keep_off {
            return false;
        }
        let text = serde_json::to_string_pretty(book).expect("the pages are plain data");
        let beside = path.with_extension("json.tmp");
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&beside, text))
            .and_then(|()| std::fs::rename(&beside, path));
        if let Err(error) = &written {
            warn!(%error, "Could not save the deck");
        }
        written.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn program(name: &str) -> Do {
        Do::new("open", "program", json!({ "app": name }))
    }

    fn volume() -> Do {
        Do::new("sound", "volume", Value::Null)
    }

    fn player() -> Do {
        Do::new("music", "player", Value::Null)
    }

    fn names(book: &Book, page: usize) -> Vec<&str> {
        let buttons = book.pages[page].buttons.iter();
        buttons.map(|b| b.what.text("app").unwrap_or("")).collect()
    }

    fn fixed(first: Vec<Do>) -> (Book, u32) {
        let mut book = Book::new(first);
        let page = book.pages[0].id;
        book.change(Change::Grid {
            page,
            grid: Some(Grid::DEFAULT),
        })
        .unwrap();
        (book, page)
    }

    #[test]
    fn pins_survive_removal_older_adds_and_a_restart() {
        let (mut book, page) = fixed(vec![program("a"), program("record")]);
        let button = book.pages[0].buttons[1].id;
        let other = book.pages[0].buttons[0].id;
        book.change(Change::Pin {
            page,
            button,
            slot: 11,
            swap: None,
        })
        .unwrap();
        book.change(Change::AddAt {
            page,
            slot: 4,
            what: program("replay"),
        })
        .unwrap();
        book.change(Change::Remove { button: other }).unwrap();
        book.change(Change::Add {
            page,
            at: 1000,
            what: volume(),
        })
        .unwrap();
        assert_eq!(names(&book, 0), ["", "replay", "record"]);
        let slots = |book: &Book| {
            book.pages[0]
                .buttons
                .iter()
                .map(|b| b.slot.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(slots(&book), [0, 4, 11]);
        let path = folder("pinned");
        let mut shelf = Shelf::at(&path);
        assert!(shelf.write(&book));
        assert_eq!(shelf.read(), Some(book.clone()));
        let mut legacy = serde_json::to_value(&book).unwrap();
        let list = legacy["pages"][0]["buttons"].as_array_mut().unwrap();
        // A legacy reader sees three real buttons. It can add an unpinned
        // one and the newer host still keeps Record in the corner.
        assert_eq!(list.len(), 3);
        list.push(json!({"id": 48,"do": program("legacy")}));
        std::fs::write(path.join(FILE), legacy.to_string()).unwrap();
        assert_eq!(slots(&shelf.read().unwrap()), [0, 2, 4, 11]);
        legacy["pages"][0]["grid"] = json!({"columns": 0, "rows": 3});
        std::fs::write(path.join(FILE), legacy.to_string()).unwrap();
        let recovered = shelf.read().unwrap();
        assert_eq!(recovered.pages[0].grid, None);
        assert!(recovered.buttons().all(|b| b.slot.is_none()));
        assert_eq!(recovered.buttons().count(), 4);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn restoring_legacy_buttons_reserves_the_only_wide_hole_without_losing_any_pins() {
        //  .      .     Record
        //  .    Replay    .
        // An older app added one regular button and then a slider. A
        // first-fit repair takes the only space where the slider can go.
        let mut book = Book::new(vec![
            program("record"),
            program("replay"),
            program("mail"),
            volume(),
        ]);
        let page = &mut book.pages[0];
        let shape = Grid {
            columns: 3,
            rows: 2,
        };
        page.grid = Some(shape);
        page.buttons[0].slot = Some(2);
        page.buttons[1].slot = Some(4);
        page.restore_grid();
        assert_eq!(page.grid, Some(shape));
        assert_eq!(
            page.buttons.iter().map(|b| b.slot).collect::<Vec<_>>(),
            [Some(0), Some(2), Some(3), Some(4)]
        );
        assert_eq!(names(&book, 0), ["", "record", "mail", "replay"]);
        let once = book.clone();
        book.pages[0].restore_grid();
        assert_eq!(book, once);
    }

    #[test]
    fn fixing_a_page_preserves_gaps_and_resizing_respects_surviving_slots() {
        let (book, _) = fixed(vec![volume(), volume(), program("corner")]);
        let slots = |book: &Book| {
            book.buttons()
                .map(|button| button.slot.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(slots(&book), [0, 3, 5]);
        let mut book = Book::new(vec![
            program("a"),
            program("b"),
            program("c"),
            program("outside"),
            program("keep"),
        ]);
        let page = book.pages[0].id;
        let keep = book.pages[0].buttons[4].id;
        let outside = book.pages[0].buttons[3].id;
        book.change(Change::Grid {
            page,
            grid: Some(Grid {
                columns: 4,
                rows: 3,
            }),
        })
        .unwrap();
        book.change(Change::Pin {
            page,
            button: outside,
            slot: 3,
            swap: None,
        })
        .unwrap();
        book.change(Change::Pin {
            page,
            button: keep,
            slot: 4,
            swap: None,
        })
        .unwrap();
        book.change(Change::Grid {
            page,
            grid: Some(Grid::DEFAULT),
        })
        .unwrap();
        assert_eq!(book.button(keep).unwrap().slot, Some(3));
        assert_eq!(slots(&book), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn a_dense_page_can_be_pinned_again_after_switching_back_to_automatic() {
        let (mut book, page) = fixed(vec![volume(); 4]);
        let grid = Grid {
            columns: 2,
            rows: 6,
        };
        book.change(Change::Grid {
            page,
            grid: Some(grid),
        })
        .unwrap();
        for slot in [8, 10] {
            book.change(Change::AddAt {
                page,
                slot,
                what: volume(),
            })
            .unwrap();
        }
        book.change(Change::Grid { page, grid: None }).unwrap();
        let items = [(2, None); 6];
        assert!(Grid::DEFAULT.arrange(&items).is_none());
        assert_eq!(Grid::fitting(&items).first(), Some(&grid));
        book.change(Change::Grid {
            page,
            grid: Some(grid),
        })
        .unwrap();
        assert_eq!(book.buttons().count(), 6);
        assert_eq!(book.buttons().last().unwrap().slot, Some(10));
    }

    #[test]
    fn wide_buttons_never_wrap_overlap_or_erase_a_pin() {
        let (mut book, page) = fixed(vec![player(), program("record"), volume()]);
        let button = book.pages[0].buttons[1].id;
        let before = book.clone();
        for change in [
            Change::AddAt {
                page,
                slot: 8,
                what: volume(),
            },
            Change::AddAt {
                page,
                slot: 12,
                what: program("outside"),
            },
            Change::AddAt {
                page,
                slot: usize::MAX,
                what: volume(),
            },
            Change::Pin {
                page,
                button,
                slot: 5,
                swap: None,
            },
            Change::Grid {
                page,
                grid: Some(Grid {
                    columns: 2,
                    rows: 6,
                }),
            },
            Change::Grid {
                page,
                grid: Some(Grid {
                    columns: usize::MAX,
                    rows: 1,
                }),
            },
        ] {
            assert_eq!(book.change(change), Err(Refused::NoRoom));
            assert_eq!(book, before);
        }
        book.change(Change::Pin {
            page,
            button,
            slot: 11,
            swap: None,
        })
        .unwrap();
        book.change(Change::Grid {
            page,
            grid: Some(Grid {
                columns: 4,
                rows: 3,
            }),
        })
        .unwrap();
        assert!(book.button(button).unwrap().slot.unwrap() < 12);
        book.change(Change::Grid { page, grid: None }).unwrap();
        assert!(book.buttons().all(|b| b.slot.is_none()));
        assert!(serde_json::to_value(&book).unwrap()["pages"][0]
            .get("grid")
            .is_none());
    }

    #[test]
    fn only_the_named_neighbour_can_trade_places_even_on_a_full_grid() {
        let (mut book, page) = fixed((0..12).map(|i| program(&i.to_string())).collect());
        let button = book.pages[0].buttons[0].id;
        let last = book.pages[0].buttons[11].id;
        let before = book.clone();
        let change = Change::Pin {
            page,
            button,
            slot: 11,
            swap: Some(last),
        };
        book.change(change.clone()).unwrap();
        assert_eq!(book.button(button).unwrap().slot, Some(11));
        assert_eq!(book.button(last).unwrap().slot, Some(0));
        assert_eq!(book.changed_by(&change, &before).len(), 2);
        let after = book.clone();
        assert_eq!(book.change(change), Err(Refused::Gone));
        assert_eq!(book, after);
        book.go_back(before.clone());
        assert_eq!(book, before);
    }

    #[test]
    fn a_cross_page_pin_is_atomic_and_does_not_follow_a_button_back_to_auto() {
        let (mut book, page) = fixed(vec![program("a")]);
        book.change(Change::AddPageWith {
            what: vec![program("b")],
        })
        .unwrap();
        let other = book.pages[1].id;
        let button = book.pages[1].buttons[0].id;
        let before = book.clone();
        assert_eq!(
            book.change(Change::Pin {
                page,
                button,
                slot: 0,
                swap: None
            }),
            Err(Refused::NoRoom)
        );
        assert_eq!(book, before);
        book.change(Change::Pin {
            page,
            button,
            slot: 9,
            swap: None,
        })
        .unwrap();
        assert_eq!(book.button(button).unwrap().slot, Some(9));
        assert!(book.pages[1].buttons.is_empty());
        book.change(Change::Move {
            page: other,
            button,
            at: 0,
        })
        .unwrap();
        assert_eq!(book.button(button).unwrap().slot, None);
        assert_eq!(names(&book, 0), ["a"]);
    }

    #[test]
    fn a_page_takes_what_fits_a_phone_and_no_more() {
        let mut book = Book::new(vec![volume(), program("a"), player()]);
        let page = book.pages[0].id;
        for name in ["b", "c", "d", "e", "f", "g"] {
            let what = program(name);
            assert_eq!(book.change(Change::Add { page, at: 99, what }), Ok(()));
        }
        let before = book.clone();
        let what = program("h");
        let full = book.change(Change::Add { page, at: 0, what });
        assert_eq!(full, Err(Refused::PageFull));
        assert_eq!(book, before, "a refused change changes nothing");
    }

    /// The same buttons on a screen twice as wide need half the rows.
    #[test]
    fn a_page_for_a_phone_fits_a_tablet() {
        let forms = [Form::Button, Form::Level, Form::Player];
        for case in 0..3usize.pow(8) {
            let list: Vec<_> = (0..8).map(|i| forms[case / 3usize.pow(i) % 3]).collect();
            for count in 0..=list.len() {
                let list = &list[..count];
                if rows(list.iter().copied()) > ROWS {
                    continue;
                }
                let (mut wide, mut left) = (0, 0);
                for form in list {
                    if form.width() > left {
                        (wide, left) = (wide + 1, 6);
                    }
                    left -= form.width();
                }
                assert!(wide <= 2, "{list:?}");
            }
        }
    }

    #[test]
    fn buttons_move_within_and_between_pages() {
        let mut book = Book::new(vec![program("a"), program("b"), program("c")]);
        let [a, _, c] = [0, 1, 2].map(|i| book.pages[0].buttons[i].id);
        let first = book.pages[0].id;
        let to = |button, page, at| Change::Move { button, page, at };
        book.change(to(c, first, 0)).unwrap();
        assert_eq!(names(&book, 0), ["c", "a", "b"]);
        book.change(to(c, first, 2)).unwrap();
        assert_eq!(names(&book, 0), ["a", "b", "c"]);
        book.change(Change::AddPage).unwrap();
        let second = book.pages[1].id;
        book.change(to(a, second, 0)).unwrap();
        assert_eq!(
            (names(&book, 0), names(&book, 1)),
            (vec!["b", "c"], vec!["a"])
        );
        assert_eq!(book.change(to(99, first, 0)), Err(Refused::Gone));
        assert_eq!(book.change(to(a, 99, 0)), Err(Refused::Gone));
        assert_eq!(names(&book, 1), ["a"]);
    }

    #[test]
    fn names_and_pictures_can_be_given_and_taken_back() {
        let mut book = Book::new(vec![program("a")]);
        let button = book.pages[0].buttons[0].id;
        let name = |text: &str| Change::Name {
            button,
            name: Some(text.into()),
        };
        book.change(name("  Mein\nBrowser ")).unwrap();
        assert_eq!(
            book.button(button).unwrap().name.as_deref(),
            Some("Mein Browser")
        );
        book.change(name("   ")).unwrap();
        assert_eq!(book.button(button).unwrap().name, None);
        let picture = |name: &str| Change::Picture {
            button,
            picture: Some(name.into()),
        };
        book.change(picture("star")).unwrap();
        assert_eq!(
            book.change(picture("nonsense")),
            Err(Refused::UnknownPicture)
        );
        assert_eq!(
            book.button(button).unwrap().picture.as_deref(),
            Some("star")
        );
    }

    #[test]
    fn a_number_is_never_used_again() {
        let mut book = Book::new(vec![program("a")]);
        let (page, a) = (book.pages[0].id, book.pages[0].buttons[0].id);
        book.change(Change::Remove { button: a }).unwrap();
        let what = program("b");
        book.change(Change::Add { page, at: 0, what }).unwrap();
        assert_ne!(book.pages[0].buttons[0].id, a);
        assert_eq!(
            book.change(Change::Remove { button: a }),
            Err(Refused::Gone)
        );
    }

    #[test]
    fn the_last_page_stays() {
        let mut book = Book::new(vec![]);
        let page = book.pages[0].id;
        let refused = book.change(Change::RemovePage { page });
        assert_eq!(refused, Err(Refused::LastPage));
        book.change(Change::AddPage).unwrap();
        book.change(Change::RemovePage { page }).unwrap();
        assert_eq!(book.pages.len(), 1);
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("em-deck-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn the_file_keeps_what_this_version_does_not_know() {
        let folder = folder("unknown");
        let saved = json!({
            "version": 1, "next": 9, "colour": "blue",
            "pages": [{ "id": 1, "title": "Work", "buttons": [
                { "id": 2, "glow": true, "do": { "by": "lamp", "what": "on", "with": [1] } },
            ]}],
        });
        std::fs::write(folder.join(FILE), saved.to_string()).unwrap();
        let mut shelf = Shelf::at(&folder);
        let mut book = shelf.read().unwrap();
        book.change(Change::Name {
            button: 2,
            name: Some("Lamp".into()),
        })
        .unwrap();
        assert!(shelf.write(&book));
        let text = std::fs::read_to_string(folder.join(FILE)).unwrap();
        let mut expected = saved;
        expected["pages"][0]["buttons"][0]["name"] = json!("Lamp");
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), expected);
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Neither the menu nor the pages go back with a change to the other.
    #[test]
    fn the_pencils_menu_lies_beside_the_pages() {
        let mut book = Book::new(vec![program("a")]).with_ring();
        let ids = |book: &Book| book.places().map(|place| place.id).collect::<Vec<_>>();
        let first = ids(&book);
        assert_eq!(first.len(), 6);
        assert_eq!(book.all().count(), 7);
        let before = book.clone();
        let button = book.pages[0].buttons[0].id;
        assert_eq!(
            book.change(Change::Remove { button: first[0] }),
            Err(Refused::Gone)
        );
        book.change(Change::Remove { button }).unwrap();
        let place = first[0];
        book.change_ring(pencil::Change::Remove { place }).unwrap();
        book.go_back(before);
        assert!(book.button(button).is_some());
        assert_eq!(ids(&book), first[1..]);
        assert_eq!(book.clone().with_ring(), book);
    }

    #[test]
    fn the_pencils_menu_is_saved_with_what_this_version_does_not_know() {
        let place = |id: u32| json!({ "id": id, "do": { "by": "pencil", "what": "undo" } });
        let mut saved = json!({
            "version": 1, "next": 9, "pages": [{ "id": 1, "buttons": [] }],
            "pencil": { "turned": 15, "places": [place(2), place(3), place(4), place(5)] },
        });
        let book: Book = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(book.places().count(), 4);
        assert_eq!(serde_json::to_value(&book).unwrap(), saved);
        for damaged in [json!(7), json!({ "places": [place(2)] }), json!({})] {
            saved["pencil"] = damaged;
            let book: Book = serde_json::from_value(saved.clone()).unwrap();
            assert_eq!(book.pages.len(), 1);
            assert_eq!(book.with_ring().places().count(), 6);
        }
    }

    #[test]
    fn a_file_from_later_stays_and_a_damaged_one_is_put_aside() {
        let folder = folder("later");
        let path = folder.join(FILE);
        let later = r#"{"version": 2, "books": []}"#;
        std::fs::write(&path, later).unwrap();
        let mut shelf = Shelf::at(&folder);
        assert!(shelf.read().is_none());
        assert!(!shelf.write(&Book::new(vec![])));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), later);

        std::fs::write(&path, "{\"version\": 1, \"pa").unwrap();
        let mut shelf = Shelf::at(&folder);
        assert!(shelf.read().is_none());
        assert!(folder.join("deck.damaged.json").exists());
        assert!(shelf.write(&Book::new(vec![volume()])));
        assert_eq!(Shelf::at(&folder).read(), Some(Book::new(vec![volume()])));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
