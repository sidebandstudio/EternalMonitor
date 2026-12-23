//! The deck: buttons on the phone or tablet that act on this computer.
//!
//! The computer owns everything about them. It keeps the pages
//! ([`book`]), asks the sources what each button is and does ([`source`]),
//! and tells the device what to draw ([`messages`]). The device sends which
//! button was pressed, nothing else. The window, the device and whoever else
//! is allowed to change the pages all use [`Deck::change`] and
//! [`Deck::view`].
//!
//! One thread does the work, from the first time anyone looks at the
//! buttons. It asks Windows for the volume or what plays only while someone
//! does.

pub mod book;
mod keys;
pub(crate) mod messages;
mod music;
pub(crate) mod obs;
mod open;
mod sample;
mod sound;
pub mod source;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use eternal_wire::v2::talk::{Talk, TalkEnd};
use parking_lot::Mutex;
use tracing::{debug, info};

use crate::i18n::{self, Lang};
use book::{Book, Change, Refused, Shelf};
use messages::{ButtonSaid, GroupSaid, Heard, New, NowSaid, OfferSaid, PageSaid, Said};
use source::{say, say_with, Do, Face, Form, Group, Look, Now, Part, Picture, Source, Words};

pub use keys::checked as shortcut;
pub use open::web as web_page;

/// How often the computer is looked at while someone sees the buttons.
const LOOK: Duration = Duration::from_millis(250);
/// Older presses are dropped: whoever pressed has given up by then, and may
/// have pressed again.
const TOO_LATE: Duration = Duration::from_secs(2);
/// With more of its messages still on their way, the state of the buttons
/// waits for the next look.
const BUSY: usize = 6;
const UNDO_STEPS: usize = 20;

/// Whether the computer takes presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Ready {
    #[default]
    Yes,
    /// Locked, or Windows asks for permission on its own screen.
    Locked,
}

impl Ready {
    fn says(self) -> Option<Words> {
        (self == Self::Locked).then(|| say("Locked. Unlock it to use the buttons."))
    }
}

/// What the deck needs of the computer it runs on.
pub(crate) struct Computer {
    pub sources: Vec<Box<dyn Source>>,
    pub ready: Box<dyn Fn() -> Ready>,
}

type Meet = Box<dyn Fn() -> Computer + Send + Sync>;
type Wake = Box<dyn Fn() + Send + Sync>;

enum Work {
    /// Look at everything again: something changed, or someone looks now.
    Look,
    Press(Press),
    /// Something no button does.
    Do(Do),
    /// The device wants to know what could go on a button.
    Find {
        session: u32,
        n: u32,
    },
}

struct Press {
    /// Who hears what came of it. The window asks nobody.
    answer: Option<(u32, u32)>,
    button: u32,
    part: Part,
}

/// The talk with the device of one session.
struct Conversation {
    session: u32,
    end: TalkEnd,
    /// From its hello on.
    lang: Option<Lang>,
    looks: bool,
    /// What it heard last, to say only what changed.
    pages: Vec<u8>,
    now: HashMap<u32, NowSaid>,
    ready: Option<Ready>,
    /// Its question about offers, until all are found, and whether it got a
    /// first answer.
    finds: Option<(u32, bool)>,
}

impl Conversation {
    fn new(session: u32) -> Self {
        Self {
            session,
            end: TalkEnd::default(),
            lang: None,
            looks: false,
            pages: Vec::new(),
            now: HashMap::new(),
            ready: None,
            finds: None,
        }
    }

    fn say(&mut self, said: &Said) {
        self.end.say(&said.bytes(), Instant::now());
    }

    fn done(&mut self, n: u32, result: Result<(), Words>) {
        let lang = self.lang.unwrap_or(Lang::En);
        self.say(&Said::Done {
            n,
            ok: result.is_ok(),
            says: result.err().map(|words| words.spoken(lang)),
        });
    }
}

#[derive(Default)]
struct State {
    /// This computer's name.
    computer: String,
    shelf: Shelf,
    /// From the first look on.
    book: Option<Book>,
    before: Vec<Book>,
    faces: HashMap<u32, Face>,
    groups: Vec<Group>,
    ready: Ready,
    talk: Option<Conversation>,
    /// The window shows the buttons.
    window: bool,
    wake: Option<Wake>,
    work: Option<mpsc::Sender<Work>>,
}

/// The buttons, as the window shows them.
#[derive(Debug, Clone, Default)]
pub struct View {
    /// Nothing has been looked at yet. It takes a moment.
    pub starting: bool,
    pub ready: Ready,
    pub pages: Vec<PageView>,
    pub groups: Vec<Group>,
    pub can_undo: bool,
    /// A device shows the buttons now.
    pub on_a_device: bool,
}

#[derive(Debug, Clone)]
pub struct PageView {
    pub id: u32,
    pub buttons: Vec<ButtonView>,
}

#[derive(Debug, Clone)]
pub struct ButtonView {
    pub id: u32,
    pub form: Form,
    pub name: Words,
    /// The name was given to it.
    pub renamed: bool,
    pub symbol: String,
    pub picture: Option<Arc<Picture>>,
    pub now: Now,
    /// What a press does, in a sentence.
    pub does: Words,
}

pub struct Deck {
    state: Mutex<State>,
    pub(crate) obs: Arc<obs::Link>,
    /// The device should hear something.
    changed: tokio::sync::Notify,
    meet: Meet,
}

impl Default for Deck {
    fn default() -> Self {
        #[cfg(windows)]
        return Self::with(windows::computer);
        #[cfg(not(windows))]
        Self::with(|| Computer {
            sources: Vec::new(),
            ready: Box::new(Ready::default),
        })
    }
}

impl Deck {
    /// `meet` is called on the deck's thread, the first time anyone looks.
    pub(crate) fn with(meet: impl Fn() -> Computer + Send + Sync + 'static) -> Self {
        Self {
            state: Mutex::default(),
            obs: Arc::default(),
            changed: tokio::sync::Notify::new(),
            meet: Box::new(meet),
        }
    }

    /// The buttons of a computer that is always the same.
    #[doc(hidden)]
    pub fn sample() -> Self {
        let deck = Self::with(sample::computer);
        deck.obs.pretend(sample::obs());
        deck
    }

    /// OBS of [`Self::sample`] wants its password.
    #[doc(hidden)]
    pub fn sample_asks_for_password(&self) {
        self.obs.pretend(obs::Seen {
            stage: obs::Stage::Asks { wrong: true },
            ..Default::default()
        });
    }

    /// Keeps the pages in `folder` from now on.
    pub fn open(&self, folder: &Path) {
        self.state.lock().shelf = Shelf::at(folder);
        self.obs.open(folder);
    }

    /// The window is there; `wake` makes it draw again.
    pub fn attach(&self, wake: impl Fn() + Send + Sync + 'static) {
        self.state.lock().wake = Some(Box::new(wake));
    }

    /// The window shows the buttons, or no longer.
    pub fn shown_in_window(self: &Arc<Self>, shown: bool) {
        let mut state = self.state.lock();
        if shown && !state.window {
            self.start(&mut state);
            state.send(Work::Look);
        }
        state.window = shown;
    }

    /// The pages as they are. The first one asked for starts the deck.
    pub fn view(self: &Arc<Self>) -> View {
        let mut state = self.state.lock();
        self.start(&mut state);
        let Some(book) = &state.book else {
            return View {
                starting: true,
                ..Default::default()
            };
        };
        let button = |button: &book::Button| {
            let face = state.faces.get(&button.id);
            ButtonView {
                id: button.id,
                form: Form::of(&button.what),
                name: name_of(button, face),
                renamed: button.name.is_some(),
                symbol: symbol_of(button, face).into(),
                picture: picture_of(button, face),
                now: face.map(|face| face.now.clone()).unwrap_or_default(),
                does: face.map_or_else(unknown, |face| {
                    does(&button.what, &face.name, i18n::active())
                }),
            }
        };
        View {
            starting: false,
            ready: state.ready,
            pages: book
                .pages
                .iter()
                .map(|page| PageView {
                    id: page.id,
                    buttons: page.buttons.iter().map(button).collect(),
                })
                .collect(),
            groups: state.groups.clone(),
            can_undo: !state.before.is_empty(),
            on_a_device: state.talk.as_ref().is_some_and(|talk| talk.looks),
        }
    }

    /// Changes the pages, for whoever asks. It is saved and on the device
    /// right after.
    pub fn change(&self, change: Change) -> Result<(), Refused> {
        self.state.lock().change(change)
    }

    /// Presses a button from here.
    pub fn press(&self, button: u32, part: Part) {
        self.state.lock().send(Work::Press(Press {
            answer: None,
            button,
            part,
        }));
    }

    /// Opens OBS, if it is among the programs here.
    pub(crate) fn open_obs(&self) {
        let state = self.state.lock();
        if let Some(what) = state.program_of_obs() {
            state.send(Work::Do(what));
        }
    }

    /// OBS is among the programs here.
    pub(crate) fn has_obs(&self) -> bool {
        self.state.lock().program_of_obs().is_some()
    }

    // ── The device ─────────────────────────────────────────────────────────

    /// Takes in what the device of `session` sent. `lateness` says how much
    /// longer than usual something sent at that time of the device's clock
    /// took.
    pub(crate) fn hear(
        self: &Arc<Self>,
        session: u32,
        talk: Talk,
        now: Instant,
        mut lateness: impl FnMut(u64) -> Option<Duration>,
    ) {
        let mut state = self.state.lock();
        let state = &mut *state;
        self.start(state);
        if state.talk.as_ref().is_none_or(|t| t.session != session) {
            state.talk = Some(Conversation::new(session));
        }
        let talking = state.talk.as_mut();
        let messages = talking.map(|talking| talking.end.hear(talk, now));
        for message in messages.unwrap_or_default() {
            match serde_json::from_slice(&message) {
                Ok(heard) => state.take_in(session, heard, &mut lateness),
                Err(error) => debug!(%error, "The device said something unknown about its buttons"),
            }
        }
        // Even an answer without words has to go out.
        self.changed.notify_one();
    }

    /// The session is over. Nothing of its talk goes on in the next.
    pub(crate) fn hang_up(&self) {
        self.state.lock().talk = None;
    }

    /// Something is to be sent to the device.
    pub(crate) async fn changed(&self) {
        self.changed.notified().await;
    }

    /// When [`Self::next`] has a datagram for the device of `session`.
    pub(crate) fn due(&self) -> Option<Instant> {
        self.state.lock().talk.as_ref()?.end.due()
    }

    pub(crate) fn next(&self, session: u32, now: Instant) -> Option<Talk> {
        let mut state = self.state.lock();
        let talk = state.talk.as_mut().filter(|t| t.session == session)?;
        talk.end.next(now)
    }

    // ── The work ───────────────────────────────────────────────────────────

    /// Starts the deck's thread, the first time.
    fn start(self: &Arc<Self>, state: &mut State) {
        state.work.get_or_insert_with(|| {
            let (sender, receiver) = mpsc::channel();
            let deck = Arc::downgrade(self);
            std::thread::Builder::new()
                .name("deck".into())
                .spawn(move || run(&deck, &receiver))
                .expect("a thread for the deck");
            sender
        });
    }
}

impl State {
    /// Someone sees the buttons.
    fn watched(&self) -> bool {
        self.window || self.talk.as_ref().is_some_and(|talk| talk.looks)
    }

    fn change(&mut self, change: Change) -> Result<(), Refused> {
        let book = self.book.as_mut().ok_or(Refused::Gone)?;
        if change == Change::Undo {
            book.go_back(self.before.pop().ok_or(Refused::NothingToUndo)?);
        } else {
            let before = book.clone();
            book.change(change.clone())?;
            self.before.push(before);
            if self.before.len() > UNDO_STEPS {
                self.before.remove(0);
            }
        }
        // The face of an offer is known already, so a new button isn't blank
        // until the next look.
        if let Change::Add { what, .. } = &change {
            let mut offers = self.groups.iter().flat_map(|group| &group.offers);
            let offer = offers.find(|offer| offer.what == *what);
            let new = book.buttons().map(|button| button.id).max();
            if let (Some(offer), Some(new)) = (offer, new) {
                self.faces.insert(new, offer.face.clone());
            }
        }
        self.shelf.write(book);
        self.send(Work::Look);
        Ok(())
    }

    fn program_of_obs(&self) -> Option<Do> {
        let offers = self.groups.iter().flat_map(|group| &group.offers);
        let mut programs = offers.map(|offer| &offer.what);
        let name = |what: &&Do| {
            what.text("name")
                .is_some_and(|n| n.starts_with("OBS Studio"))
        };
        programs.find(name).cloned()
    }

    /// Nothing before the deck has started: there is no button yet.
    fn send(&self, work: Work) {
        if let Some(sender) = &self.work {
            let _ = sender.send(work);
        }
    }

    fn take_in(
        &mut self,
        session: u32,
        heard: Heard,
        lateness: &mut impl FnMut(u64) -> Option<Duration>,
    ) {
        let Some(talk) = self.talk.as_mut() else {
            return;
        };
        match heard {
            Heard::Hello { v, lang } => {
                info!(version = v, language = %lang, "The device shows its buttons");
                talk.lang = Some(Lang::from_code(&lang).unwrap_or(Lang::En));
                talk.looks = true;
                self.send(Work::Look);
            }
            Heard::Look { on } => {
                talk.looks = on;
                if on {
                    self.send(Work::Look);
                }
            }
            Heard::Press {
                n,
                button,
                part,
                at,
            } => {
                let late = lateness(at).unwrap_or_default();
                if late > TOO_LATE {
                    info!(?late, "A press on the device came too late");
                    talk.done(n, Err(say("That came too late, so nothing happened.")));
                    return;
                }
                let answer = Some((session, n));
                self.send(Work::Press(Press {
                    answer,
                    button,
                    part,
                }));
            }
            Heard::Want { pictures } => {
                let offers = self.groups.iter().flat_map(|group| &group.offers);
                let faces = self.faces.values().chain(offers.map(|offer| &offer.face));
                let known: HashMap<_, _> = faces
                    .flat_map(|face| face.picture.iter().chain(&face.now.picture))
                    .map(|picture| (picture.id.as_str(), picture))
                    .collect();
                for picture in pictures.iter().filter_map(|id| known.get(id.as_str())) {
                    talk.end.say(&messages::picture(picture), Instant::now());
                }
            }
            Heard::Find { n } => self.send(Work::Find { session, n }),
            Heard::Change { n, change } => {
                let result = change
                    .change(|new| self.what_of(new))
                    .and_then(|change| self.change(change).map_err(Refused::says));
                if let Some(talk) = self.talk.as_mut() {
                    talk.done(n, result);
                }
            }
        }
    }

    /// What a new button does, from what the device sent.
    fn what_of(&self, new: New) -> Result<Do, Words> {
        match new {
            New::Offer(id) => {
                let mut offers = self.groups.iter().flat_map(|group| &group.offers);
                let offer = offers.find(|offer| offer.what.id() == id);
                offer
                    .map(|offer| offer.what.clone())
                    .ok_or_else(|| Refused::Gone.says())
            }
            New::Keys(keys) => keys::checked(&keys),
            New::Web(address) => open::web(&address),
        }
    }

    /// Tells the device what changed since it last heard.
    fn tell(&mut self) {
        let (Some(book), Some(talk)) = (&self.book, self.talk.as_mut()) else {
            return;
        };
        let Some(lang) = talk.lang.filter(|_| talk.looks) else {
            return;
        };
        if talk.ready != Some(self.ready) {
            talk.ready = Some(self.ready);
            talk.say(&Said::Pc {
                ready: self.ready == Ready::Yes,
                says: self.ready.says().map(|words| words.spoken(lang)),
            });
        }
        let pages = Said::Pages {
            v: messages::VERSION,
            computer: self.computer.clone(),
            undo: !self.before.is_empty(),
            pages: book
                .pages
                .iter()
                .map(|page| PageSaid {
                    id: page.id,
                    buttons: page
                        .buttons
                        .iter()
                        .map(|button| {
                            let face = self.faces.get(&button.id);
                            ButtonSaid {
                                id: button.id,
                                form: Form::of(&button.what),
                                name: name_of(button, face).spoken(lang),
                                does: face
                                    .map(|face| does(&button.what, &face.name, lang).spoken(lang))
                                    .unwrap_or_default(),
                                symbol: symbol_of(button, face).into(),
                                picture: picture_of(button, face).map(|p| p.id.clone()),
                            }
                        })
                        .collect(),
                })
                .collect(),
        }
        .bytes();
        if pages != talk.pages {
            talk.end.say(&pages, Instant::now());
            talk.pages = pages;
            // It drew the buttons anew, so it hears how each is.
            talk.now.clear();
        }
        if talk.end.waiting() > BUSY {
            return;
        }
        let mut of = BTreeMap::new();
        for button in book.buttons() {
            let Some(face) = self.faces.get(&button.id) else {
                continue;
            };
            let now = NowSaid {
                look: face.now.look,
                says: face.now.says.as_ref().map(|words| words.spoken(lang)),
                more: face.now.more.as_ref().map(|words| words.spoken(lang)),
                level: face.now.level,
                picture: face.now.picture.as_ref().map(|p| p.id.clone()),
            };
            if talk.now.get(&button.id) != Some(&now) {
                talk.now.insert(button.id, now.clone());
                of.insert(button.id, now);
            }
        }
        if !of.is_empty() {
            talk.say(&Said::State { of });
        }
    }

    fn tell_offers(&mut self) {
        let Some(talk) = self.talk.as_mut() else {
            return;
        };
        let (Some((n, _)), Some(lang)) = (talk.finds, talk.lang) else {
            return;
        };
        let groups: Vec<_> = self
            .groups
            .iter()
            .map(|group| GroupSaid {
                id: group.id,
                name: group.name.spoken(lang),
                searching: group.searching,
                note: group.note.as_ref().map(|note| note.spoken(lang)),
                offers: group
                    .offers
                    .iter()
                    .map(|offer| OfferSaid {
                        id: offer.what.id(),
                        form: Form::of(&offer.what),
                        name: offer.face.name.spoken(lang),
                        does: does(&offer.what, &offer.face.name, lang).spoken(lang),
                        symbol: offer.face.symbol,
                        picture: offer.face.picture.as_ref().map(|p| p.id.clone()),
                    })
                    .collect(),
            })
            .collect();
        let searching = groups.iter().any(|group| group.searching);
        talk.finds = searching.then_some((n, true));
        talk.say(&Said::Offers { n, groups });
    }
}

/// A picture of `pixels`, RGBA from the top row on.
fn png(width: u32, height: u32, pixels: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(pixels).ok()?;
    writer.finish().ok()?;
    Some(bytes)
}

/// What a press does, in a sentence. `name` is the action's own.
pub fn does(what: &Do, name: &Words, lang: Lang) -> Words {
    match (what.by.as_str(), what.what.as_str()) {
        ("sound", "volume") => say("Louder, quieter, off and on"),
        ("sound", "microphone") => say("Turns your microphone off and on"),
        ("sound", "mute") => say("Turns the sound off and on"),
        ("music", "player") => say("Play, pause and change the title"),
        ("open", _) => say_with("Opens {name}", &[("name", &name.spoken(lang))]),
        ("keys", _) => keys::does(what),
        ("obs", _) => obs::does(what),
        _ => name.clone(),
    }
}

fn name_of(button: &book::Button, face: Option<&Face>) -> Words {
    match (&button.name, face) {
        (Some(name), _) => Words::Name(name.clone()),
        (None, Some(face)) => face.name.clone(),
        (None, None) => Words::Name(String::new()),
    }
}

fn symbol_of<'a>(button: &'a book::Button, face: Option<&Face>) -> &'a str {
    let own = face.map_or("program", |face| face.symbol);
    button.picture.as_deref().unwrap_or(own)
}

fn picture_of(button: &book::Button, face: Option<&Face>) -> Option<Arc<Picture>> {
    face.filter(|_| button.picture.is_none())
        .and_then(|face| face.picture.clone())
}

impl Refused {
    pub fn says(self) -> Words {
        match self {
            Self::Gone => say("It isn't there any more."),
            Self::PageFull => say("This page is full."),
            Self::TooManyPages => say("There are no more pages."),
            Self::LastPage => say("The last page stays."),
            Self::NothingToUndo => say("Nothing to undo."),
            Self::UnknownPicture => say("This picture isn't available."),
        }
    }
}

/// The deck's thread. It ends with the deck.
fn run(deck: &Weak<Deck>, work: &mpsc::Receiver<Work>) {
    let Some(mut worker) = deck.upgrade().map(|deck| Worker::new(&deck)) else {
        return;
    };
    let mut watched = true;
    loop {
        let next = if watched {
            work.recv_timeout(LOOK)
        } else {
            work.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        if matches!(next, Err(RecvTimeoutError::Disconnected)) {
            return;
        }
        let Some(deck) = deck.upgrade() else { return };
        // What piled up meanwhile is done in order, then looked at once.
        for work in next.into_iter().chain(work.try_iter()) {
            worker.carry_out(&deck, work);
        }
        watched = worker.look(&deck);
    }
}

struct Worker {
    computer: Computer,
}

impl Worker {
    fn new(deck: &Deck) -> Self {
        let mut computer = (deck.meet)();
        let obs = obs::Obs::new(Arc::clone(&deck.obs));
        computer.sources.push(Box::new(obs));
        let read = deck.state.lock().shelf.read();
        let book = read.unwrap_or_else(|| {
            let first = computer
                .sources
                .iter_mut()
                .flat_map(|source| source.first());
            Book::new(first.collect())
        });
        info!(
            pages = book.pages.len(),
            buttons = book.buttons().count(),
            "The deck is ready"
        );
        let mut state = deck.state.lock();
        state.book = Some(book);
        state.computer = crate::discovery::hostname().unwrap_or_default();
        drop(state);
        Self { computer }
    }

    fn source(&mut self, by: &str) -> Option<&mut Box<dyn Source>> {
        self.computer.sources.iter_mut().find(|s| s.by() == by)
    }

    fn carry_out(&mut self, deck: &Deck, work: Work) {
        match work {
            Work::Look => {}
            // The window shows nothing about it, so the log is enough.
            Work::Do(what) => drop(self.press(Some(what), Part::Middle)),
            Work::Press(press) => {
                let what = {
                    let state = deck.state.lock();
                    let button = state.book.as_ref().and_then(|b| b.button(press.button));
                    button.map(|button| button.what.clone())
                };
                let result = self.press(what, press.part);
                let Some((session, n)) = press.answer else {
                    return;
                };
                let mut state = deck.state.lock();
                if let Some(talk) = state.talk.as_mut().filter(|t| t.session == session) {
                    talk.done(n, result);
                }
            }
            Work::Find { session, n } => {
                let mut state = deck.state.lock();
                if let Some(talk) = state.talk.as_mut().filter(|t| t.session == session) {
                    talk.finds = Some((n, false));
                }
            }
        }
    }

    fn press(&mut self, what: Option<Do>, part: Part) -> Result<(), Words> {
        let what = what.ok_or_else(|| Refused::Gone.says())?;
        if let Some(why) = (self.computer.ready)().says() {
            return Err(why);
        }
        let source = self.source(&what.by).ok_or_else(unknown)?;
        let result = source.press(&what, part);
        info!(by = %what.by, what = %what.what, ?part, ok = result.is_ok(), "A button was pressed");
        result
    }

    /// Looks at everything and says what changed. Returns whether anyone
    /// still wants to know.
    fn look(&mut self, deck: &Deck) -> bool {
        let (buttons, window, finds) = {
            let state = deck.state.lock();
            if !state.watched() {
                return false;
            }
            let book = state.book.as_ref().expect("the worker brought it");
            let buttons = book.buttons().map(|b| (b.id, b.what.clone()));
            let finds = state.talk.as_ref().and_then(|talk| talk.finds);
            (buttons.collect::<Vec<_>>(), state.window, finds)
        };
        let ready = (self.computer.ready)();
        for source in &mut self.computer.sources {
            source.refresh();
        }
        let faces: HashMap<_, _> = buttons
            .into_iter()
            .map(|(id, what)| {
                let face = match self.source(&what.by) {
                    Some(source) => source.face(&what),
                    None => unknown_face(),
                };
                (id, face)
            })
            .collect();
        let groups: Option<Vec<_>> = (window || finds.is_some()).then(|| {
            let sources = self.computer.sources.iter_mut();
            sources.flat_map(|source| source.offers()).collect()
        });

        let mut state = deck.state.lock();
        let mut changed = state.ready != ready || state.faces != faces;
        state.ready = ready;
        state.faces = faces;
        if let Some(groups) = groups {
            // The device hears of the first list and of each longer one.
            let new = state.groups != groups;
            changed |= new;
            state.groups = groups;
            if finds.is_some_and(|(_, answered)| new || !answered) {
                state.tell_offers();
            }
        }
        state.tell();
        if let Some(wake) = state.wake.as_ref().filter(|_| changed && state.window) {
            wake();
        }
        deck.changed.notify_one();
        state.watched()
    }
}

fn unknown() -> Words {
    say("This version can't do that.")
}

/// A button of a later version, or of a source this computer lacks.
fn unknown_face() -> Face {
    Face {
        now: Now::new(Look::Gone, unknown()),
        ..Face::new("program", say("Unknown button"))
    }
}
