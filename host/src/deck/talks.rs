//! What each device hears about the buttons, and what it asks for. Every
//! session has a talk of its own, and it ends with the session.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eternal_wire::v2::talk::{TalkEnd, TALK_MESSAGE_MAX};
use tracing::{info, warn};

use super::book::{Book, Button, Refused};
use super::messages::{
    self, ButtonSaid, GroupSaid, Heard, New, NowSaid, OfferSaid, PageSaid, RingSaid, Said, Wished,
};
use super::pencil::{self, Click};
use super::source::{say, Do, Face, Form, Group, Now, Offer, Part, Press, Words};
use super::work::Helper;
use super::{does, keys, name_of, open, picture_of, symbol_of, Ready, State};
use crate::i18n::Lang;

/// With more of its messages still on their way, the state of the buttons
/// waits for the next look.
const BUSY: usize = 6;
/// The device waits this long for a source, so that nothing it shows is
/// blank. Then it hears of the others.
const PATIENCE: Duration = Duration::from_secs(1);
/// A title or a name can have any length. A device shows less than this.
const LONGEST: usize = 100;
const LONGEST_NAME: usize = 60;
/// A device takes a few seconds to come back with its buttons or its screen.
/// After this, what was chosen for it here is forgotten.
const FULL_WISH: Duration = Duration::from_secs(10);

/// The talk with the device of one session.
#[derive(Default)]
pub(super) struct Conversation {
    pub end: TalkEnd,
    /// From its hello on.
    lang: Option<Lang>,
    looks: bool,
    /// The buttons are all it shows, or will be, as it heard last. None for
    /// an app that can't be told.
    full: Option<bool>,
    /// It has a Pencil's menu.
    pencil: bool,
    /// Its owner lets it control this computer.
    controls: bool,
    /// What it heard last, to say only what changed.
    pages: Vec<u8>,
    now: HashMap<u32, NowSaid>,
    ready: Option<Ready>,
    /// The pictures it got. It keeps them.
    pictures: HashSet<String>,
    /// Since when a button has had no face yet.
    blank: Option<Instant>,
    find: Option<Find>,
}

/// Its question about offers, until all are found.
struct Find {
    n: u32,
    /// For the Pencil's menu.
    pencil: bool,
    since: Instant,
    /// What the last answer was made of, or the one being made.
    of: Vec<Arc<Vec<Group>>>,
    /// The device has that answer.
    told: bool,
    /// The last answer.
    said: Vec<u8>,
}

/// An answer about offers that is still to be put together, without the lock.
pub(super) struct List {
    session: u32,
    n: u32,
    pencil: bool,
    lang: Lang,
    of: Vec<Arc<Vec<Group>>>,
    /// Nothing follows it.
    last: bool,
}

impl List {
    pub fn said(&self) -> Vec<u8> {
        offers_said(self.n, &self.of, self.pencil, self.lang)
    }
}

/// The very same lists, so nothing in them changed.
fn same(a: &[Arc<Vec<Group>>], b: &[Arc<Vec<Group>>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| Arc::ptr_eq(a, b))
}

/// What there is to say about the buttons.
struct Board<'a> {
    computer: &'a str,
    book: &'a Book,
    faces: &'a HashMap<u32, Face>,
    helpers: &'a [Helper],
    ready: Ready,
    undo: bool,
}

fn short(text: String, longest: usize) -> String {
    match text.char_indices().nth(longest) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text,
    }
}

fn now_said(now: &Now, lang: Lang) -> NowSaid {
    let spoken = |words: &Words| short(words.spoken(lang), LONGEST);
    NowSaid {
        look: now.look,
        says: now.says.as_ref().map(spoken),
        more: now.more.as_ref().map(spoken),
        level: now.level,
        picture: now.picture.as_ref().map(|picture| picture.id.clone()),
        tap: now.tap,
    }
}

impl Conversation {
    pub fn looks(&self) -> bool {
        self.looks
    }

    pub fn pretend(&mut self, full: Option<bool>) {
        self.full = full;
    }

    pub fn full(&self) -> Option<bool> {
        self.full
    }

    pub fn may_control(&mut self, controls: bool) {
        self.controls = controls;
    }

    pub fn finds(&self) -> bool {
        self.find.is_some()
    }

    /// False for a message the device wouldn't take. Such a one would end
    /// the whole talk.
    fn say(&mut self, message: &[u8]) -> bool {
        let fits = message.len() <= TALK_MESSAGE_MAX;
        if fits {
            self.end.say(message, Instant::now());
        } else {
            warn!(bytes = message.len(), "Too much to say about the buttons");
        }
        fits
    }

    pub fn done(&mut self, n: u32, result: Result<(), Words>) {
        let lang = self.lang.unwrap_or(Lang::En);
        let said = Said::Done {
            n,
            ok: result.is_ok(),
            says: result.err().map(|words| words.spoken(lang)),
        };
        self.say(&said.bytes());
    }

    /// Tells the device what changed since it last heard.
    fn tell(&mut self, board: &Board<'_>) {
        let Some(lang) = self.lang.filter(|_| self.looks) else {
            return;
        };
        if self.ready != Some(board.ready) {
            self.ready = Some(board.ready);
            let said = Said::Pc {
                ready: board.ready == Ready::Yes,
                says: board.ready.says().map(|words| words.spoken(lang)),
            };
            self.say(&said.bytes());
        }
        if self
            .buttons(board)
            .all(|button| board.faces.contains_key(&button.id))
        {
            self.blank = None;
        } else if self.blank.get_or_insert_with(Instant::now).elapsed() < PATIENCE {
            return;
        }
        let pages = pages_said(board, self.pencil, lang).bytes();
        if pages != self.pages {
            self.say(&pages);
            self.pages = pages;
            // It drew the buttons anew, so it hears how each is.
            self.now.clear();
        }
        if self.end.waiting() > BUSY {
            return;
        }
        let mut of = BTreeMap::new();
        for button in self.buttons(board) {
            let Some(face) = board.faces.get(&button.id) else {
                continue;
            };
            let now = now_said(&face.now, lang);
            if self.now.get(&button.id) != Some(&now) {
                self.now.insert(button.id, now.clone());
                of.insert(button.id, now);
            }
        }
        if !of.is_empty() {
            self.say(&Said::State { of }.bytes());
        }
    }

    /// Those it shows.
    fn buttons<'a>(&self, board: &Board<'a>) -> impl Iterator<Item = &'a Button> {
        let places = board.book.places().filter({
            let pencil = self.pencil;
            move |_| pencil
        });
        board.book.buttons().chain(places)
    }

    /// Answers its question about offers: once every source has said what it
    /// offers now, and again for each longer list. Returns what to answer
    /// with, if there is anything new.
    fn offers(&mut self, session: u32, helpers: &[Helper]) -> Option<List> {
        let (find, lang) = (self.find.as_mut()?, self.lang?);
        let since = find.since;
        let fresh = helpers
            .iter()
            .all(|helper| helper.offered.is_some_and(|at| at >= since));
        if !fresh && since.elapsed() < PATIENCE {
            return None;
        }
        let pencil = find.pencil;
        // For the Pencil's menu its own come first.
        let (own, shared): (Vec<_>, Vec<_>) = helpers.iter().partition(|h| h.by == pencil::BY);
        let own = own.into_iter().filter(|_| pencil);
        let of: Vec<_> = own.chain(shared).map(|h| Arc::clone(&h.groups)).collect();
        let searching = of.iter().any(|groups| groups.iter().any(|g| g.searching));
        let last = fresh && !searching;
        if same(&find.of, &of) {
            if last && find.told {
                self.find = None;
            }
            return None;
        }
        find.of.clone_from(&of);
        find.told = false;
        Some(List {
            session,
            n: find.n,
            pencil,
            lang,
            of,
            last,
        })
    }

    /// Sends `said`, which is `list`, unless a newer one is on its way.
    fn tell_list(&mut self, list: &List, said: Vec<u8>) {
        let find = self.find.as_mut();
        let Some(find) = find.filter(|find| find.n == list.n && same(&find.of, &list.of)) else {
            return;
        };
        find.told = true;
        let new = find.said != said;
        if new {
            find.said.clone_from(&said);
        }
        if list.last {
            self.find = None;
        }
        if new {
            self.say(&said);
        }
    }

    fn want(&mut self, pictures: Vec<String>, state: &Known<'_>) {
        for id in pictures {
            // Each only once, however often it asks.
            if self.pictures.contains(&id) {
                continue;
            }
            if let Some(bytes) = state.picture(&id) {
                self.say(&bytes);
                self.pictures.insert(id);
            }
        }
    }
}

/// Where the pictures are.
struct Known<'a>(&'a HashMap<u32, Face>, &'a [Helper]);

impl Known<'_> {
    fn picture(&self, id: &str) -> Option<Vec<u8>> {
        let groups = self.1.iter().flat_map(|helper| helper.groups.iter());
        let offers = groups.flat_map(|group| &group.offers);
        let mut pictures = self
            .0
            .values()
            .chain(offers.map(|offer| &offer.face))
            .flat_map(|face| face.picture.iter().chain(&face.now.picture));
        let found = pictures.find(|picture| picture.id == id)?;
        Some(messages::picture(found))
    }
}

fn pages_said(board: &Board<'_>, pencil: bool, lang: Lang) -> Said {
    let button = |button: &Button| {
        let face = board.faces.get(&button.id);
        let does = face.map(|face| does(&button.what, &face.name, lang).spoken(lang));
        ButtonSaid {
            id: button.id,
            slot: button.slot,
            form: Form::of(&button.what),
            name: short(name_of(button, face).spoken(lang), LONGEST_NAME),
            does: short(does.unwrap_or_default(), LONGEST),
            symbol: symbol_of(button, face).into(),
            picture: picture_of(button, face).map(|picture| picture.id.clone()),
        }
    };
    let pages = board.book.pages.iter().map(|page| PageSaid {
        id: page.id,
        grid: page.grid,
        buttons: page.buttons.iter().map(button).collect(),
    });
    Said::Pages {
        v: messages::VERSION,
        computer: board.computer.into(),
        undo: board.undo,
        pages: pages.collect(),
        pencil: pencil.then(|| RingSaid {
            places: board.book.places().map(button).collect(),
        }),
    }
}

fn offers_said(n: u32, of: &[Arc<Vec<Group>>], pencil: bool, lang: Lang) -> Vec<u8> {
    let fits = |offer: &&Offer| !pencil || pencil::takes(&offer.what);
    let offer = |offer: &Offer| OfferSaid {
        id: offer.what.id(),
        form: Form::of(&offer.what),
        name: short(offer.face.name.spoken(lang), LONGEST_NAME),
        does: short(
            does(&offer.what, &offer.face.name, lang).spoken(lang),
            LONGEST,
        ),
        symbol: offer.face.symbol,
        picture: offer.face.picture.as_ref().map(|p| p.id.clone()),
    };
    let groups = of.iter().flat_map(|groups| groups.iter());
    let mut groups: Vec<_> = groups
        .map(|group| GroupSaid {
            id: group.id,
            name: group.name.spoken(lang),
            searching: group.searching,
            note: group.note.as_ref().map(|note| note.spoken(lang)),
            offers: group.offers.iter().filter(fits).map(offer).collect(),
        })
        .collect();
    loop {
        let said = Said::Offers { n, groups };
        let bytes = said.bytes();
        let Said::Offers { groups: back, .. } = said else {
            unreachable!()
        };
        groups = back;
        let longest = groups.iter_mut().max_by_key(|group| group.offers.len());
        match longest {
            Some(group) if bytes.len() > TALK_MESSAGE_MAX && !group.offers.is_empty() => {
                group.offers.truncate(group.offers.len() * 3 / 4);
                let more = say("There are more. Add them on your computer.");
                group.note = Some(more.spoken(lang));
            }
            _ => return bytes,
        }
    }
}

fn no_control() -> Words {
    say("This device doesn't control this computer now.")
}

impl State {
    /// Someone sees the buttons.
    pub(super) fn watched(&self) -> bool {
        self.window || self.asks_an_agent() || self.talks.values().any(Conversation::looks)
    }

    pub(super) fn asks_an_agent(&self) -> bool {
        self.asked
            .is_some_and(|asked| asked.elapsed() < super::ASKED)
    }

    /// Tells every device what changed. The lists of offers that come back
    /// are for [`Self::tell_list`].
    pub(super) fn tell(&mut self) -> Vec<List> {
        let Some(book) = &self.book else {
            return Vec::new();
        };
        let board = Board {
            computer: &self.computer,
            book,
            faces: &self.faces,
            helpers: &self.helpers,
            ready: self.ready,
            undo: !self.before.is_empty(),
        };
        let mut lists = Vec::new();
        for (session, talk) in &mut self.talks {
            talk.tell(&board);
            lists.extend(talk.offers(*session, board.helpers));
        }
        lists
    }

    /// What was chosen here for the device, while it may still be on its way
    /// there.
    pub(super) fn full_wished(&self, now: Instant) -> Option<bool> {
        self.full_wish
            .filter(|(_, since)| now.saturating_duration_since(*since) < FULL_WISH)
            .map(|(full, _)| full)
    }

    /// Tells the device to show nothing but its buttons, or its screen again.
    /// It comes back in a new session for that, and so does the message if
    /// the old one ended before it arrived.
    pub(super) fn tell_full(&mut self, now: Instant) {
        let Some(full) = self.full_wished(now) else {
            return;
        };
        for talk in self.talks.values_mut() {
            if talk.full == Some(!full) {
                talk.say(&Said::Show { full }.bytes());
                talk.full = Some(full);
            }
        }
    }

    pub(super) fn tell_list(&mut self, list: &List, said: Vec<u8>) {
        if let Some(talk) = self.talks.get_mut(&list.session) {
            talk.tell_list(list, said);
        }
    }

    /// Tells the devices that what was just changed stays only until the
    /// program ends.
    pub(super) fn tell_unsaved(&mut self) {
        for talk in self.talks.values_mut() {
            if let Some(lang) = talk.lang {
                let says = super::not_saved().spoken(lang);
                talk.say(&Said::Unsaved { says }.bytes());
            }
        }
    }

    pub(super) fn take_in(
        &mut self,
        session: u32,
        heard: Heard,
        now: Instant,
        lateness: &mut impl FnMut(u64) -> Option<Duration>,
    ) {
        let mut made = |at| {
            let late = lateness(at).unwrap_or_default();
            now.checked_sub(late).unwrap_or(now)
        };
        let talk = self.talks.entry(session).or_default();
        match heard {
            Heard::Hello {
                v,
                lang,
                full,
                pencil,
            } => {
                info!(version = v, language = %lang, "The device shows its buttons");
                talk.lang = Some(Lang::from_code(&lang).unwrap_or(Lang::En));
                talk.looks = true;
                talk.full = full;
                talk.pencil = pencil;
                if self.full_wished(now) == full {
                    self.full_wish = None;
                }
                self.tell_full(now);
                if let Some(wake) = &self.wake {
                    wake();
                }
                self.look_again();
            }
            Heard::Look { on } => {
                talk.looks = on;
                if on {
                    self.look_again();
                }
            }
            Heard::Press {
                n,
                button,
                part,
                at,
                saw,
                tip,
            } => {
                let press = Press {
                    part,
                    saw,
                    click: tip.map(|tip| Click { session, n, tip }),
                    at: made(at),
                };
                let controls = talk.controls;
                let sent = self
                    .action(button, press, controls)
                    .and_then(|(what, press)| self.press(what, press, Some((session, n))));
                if sent.is_err() {
                    self.done(session, n, sent);
                }
            }
            Heard::Draw { n, what, at, tip } => {
                let press = Press {
                    click: tip.map(|tip| Click { session, n, tip }),
                    at: made(at),
                    ..Press::on(Part::Middle)
                };
                let sent = if talk.controls {
                    pencil::named(&what)
                        .ok_or_else(super::unknown)
                        .and_then(|what| self.press(what, press, Some((session, n))))
                } else {
                    Err(no_control())
                };
                if sent.is_err() {
                    self.done(session, n, sent);
                }
            }
            Heard::Want { pictures } => talk.want(pictures, &Known(&self.faces, &self.helpers)),
            Heard::Find { n, pencil } => {
                talk.find = Some(Find {
                    n,
                    pencil,
                    since: Instant::now(),
                    of: Vec::new(),
                    told: false,
                    said: Vec::new(),
                });
                self.look_again();
            }
            Heard::Change { n, change } => {
                let pencil = change.is_for_the_pencil();
                let result = if pencil && !talk.controls {
                    Err(no_control())
                } else {
                    change
                        .change(|new| self.what_of(new, pencil))
                        .and_then(|change| {
                            let done = match change {
                                Wished::Pages(change) => self.change(change),
                                Wished::Ring(change) => self.change_ring(change),
                            };
                            done.map_err(Refused::says)
                        })
                };
                self.done(session, n, result);
            }
        }
    }

    fn done(&mut self, session: u32, n: u32, result: Result<(), Words>) {
        if let Some(talk) = self.talks.get_mut(&session) {
            talk.done(n, result);
        }
    }

    /// What the button does that a device pressed: on a page, or in the
    /// Pencil's menu if the device may control this computer. What belongs
    /// there does nothing on a page, whoever put it into the file.
    fn action(&self, button: u32, press: Press, controls: bool) -> Result<(Do, Press), Words> {
        let gone = || Refused::Gone.says();
        let book = self.book.as_ref().ok_or_else(gone)?;
        if let Some(button) = book.button(button) {
            let what = Some(&button.what).filter(|what| what.by != pencil::BY);
            return Ok((what.cloned().ok_or_else(super::unknown)?, press));
        }
        let mut places = book.places();
        let place = places.find(|place| place.id == button).ok_or_else(gone)?;
        if !controls {
            return Err(no_control());
        }
        // The menu has no room for how things are, so it is as if they were
        // seen as they are here.
        let face = self.faces.get(&button);
        let saw = face.and_then(|face| face.now.tap).map(String::from);
        Ok((place.what.clone(), Press { saw, ..press }))
    }

    /// What a new button does, from what the device sent.
    fn what_of(&self, new: New, pencil: bool) -> Result<Do, Words> {
        let named = |offer: &&Offer, id: &str| offer.what.id() == id;
        match new {
            New::Offer(id) => {
                let offer = if pencil {
                    self.ring_offers().find(|offer| named(offer, &id))
                } else {
                    self.offers().find(|offer| named(offer, &id))
                };
                offer
                    .map(|offer| offer.what.clone())
                    .ok_or_else(|| Refused::Gone.says())
            }
            New::Keys(keys) if pencil => pencil::key(&keys),
            New::Keys(keys) => keys::checked(&keys),
            New::Web(address) => open::web(&address),
        }
    }
}
