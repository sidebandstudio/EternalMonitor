//! The deck: buttons on the phone or tablet that act on this computer.
//!
//! The computer owns everything about them. It keeps the pages
//! ([`book`]), asks the sources what each button is and does ([`source`]),
//! and tells the device what to draw ([`messages`]). The device sends which
//! button was pressed, nothing else. The window, the device and whoever else
//! is allowed to change the pages all use [`Deck::change`] and
//! [`Deck::view`].
//!
//! Threads of its own do the work ([`work`]), from the first time anyone
//! looks at the buttons. They ask the computer for the volume or what plays
//! only while someone does. Each device has a talk of its own ([`talks`]).

pub mod book;
#[cfg(any(windows, test))]
mod chord;
#[cfg(any(windows, target_os = "macos"))]
mod explorer;
pub mod grid;
mod keys;
#[cfg(target_os = "macos")]
mod mac;
pub(crate) mod messages;
mod music;
pub(crate) mod obs;
mod open;
pub(crate) mod pencil;
mod sample;
mod sound;
pub mod source;
#[cfg(any(windows, target_os = "macos", test))]
mod speakers;
mod talks;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;
mod work;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use eternal_wire::v2::talk::Talk;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::i18n::{self, Lang};
use book::{Book, Change, Changed, Refused, Shelf};
use sound::Card;
use source::{say, say_with, Do, Face, Form, Group, Look, Now, Offer, Part, Picture, Press, Words};
use talks::Conversation;
pub(crate) use work::Computer;
use work::Helper;

pub use keys::checked as shortcut;
#[cfg(test)]
pub(crate) use keys::written as written_keys;
pub use open::web as web_page;

const UNDO_STEPS: usize = 20;
/// The computer is looked at for this long after an agent asked, so that what
/// it does next meets no old lists.
const ASKED: Duration = Duration::from_secs(20);
/// Longest that whoever quits waits for the computer's sound.
const SOUND_ANSWERS: Duration = Duration::from_millis(1500);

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

type Meet = Box<dyn Fn() -> Computer + Send + Sync>;
type Wake = Box<dyn Fn() + Send + Sync>;
/// Makes what turned microphones off here, if anything did.
type Microphones = Arc<dyn Fn() -> Option<Box<dyn Card>> + Send + Sync>;

#[derive(Default)]
struct State {
    /// This computer's name.
    computer: String,
    shelf: Shelf,
    /// From the first look on.
    book: Option<Book>,
    before: Vec<Step>,
    /// Buttons changed here or on a device, for [`Deck::take_touched`].
    touched: Vec<u32>,
    faces: HashMap<u32, Face>,
    helpers: Vec<Helper>,
    ready: Ready,
    /// By session: a phone can lie beside a tablet.
    talks: BTreeMap<u32, Conversation>,
    /// The window shows the buttons.
    window: bool,
    /// Right-clicks on their way to whoever sends the input.
    clicks: Vec<(Instant, pencil::Click)>,
    /// Nothing but the buttons on the device, or its screen again: what was
    /// chosen here, and when.
    full_wish: Option<(bool, Instant)>,
    /// When an agent asked for the buttons last.
    asked: Option<Instant>,
    wake: Option<Wake>,
    /// The pages changed since they were written.
    to_save: bool,
    /// The last change couldn't be written.
    unsaved: bool,
    /// Wakes the deck's own thread.
    nudge: Option<mpsc::Sender<()>>,
}

/// The pages before a change, and the buttons it was about.
struct Step {
    book: Book,
    buttons: Vec<u32>,
}

/// What an agent changed at once, as the list keeps it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Rearranged {
    pub buttons: Vec<Changed>,
    /// The pages made for it.
    pub pages: Vec<u32>,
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
    /// The last change stays only until the program ends.
    pub unsaved: bool,
    /// A device shows the buttons now.
    pub on_a_device: bool,
}

#[derive(Debug, Clone)]
pub struct PageView {
    pub id: u32,
    pub grid: Option<grid::Grid>,
    pub buttons: Vec<ButtonView>,
}

#[derive(Debug, Clone)]
pub struct ButtonView {
    pub id: u32,
    pub slot: Option<usize>,
    pub what: Do,
    pub form: Form,
    pub name: Words,
    /// The name was given to it. The action's own is another.
    pub renamed: bool,
    pub action: Words,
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
    microphones: Microphones,
}

impl Default for Deck {
    fn default() -> Self {
        #[cfg(windows)]
        return Self::with(windows::computer).turning_off(windows::microphones);
        // The simulator's computer shares a test pattern. Give it the real
        // Pencil menu and choices without a way to type on the Mac running it.
        #[cfg(all(target_os = "macos", debug_assertions, feature = "test-hooks"))]
        if std::env::var_os("ETERNAL_E2E_DIR").is_some() {
            struct NoKeyboard;
            impl keys::Keyboard for NoKeyboard {
                fn press(&mut self, _: &keys::Keys) -> bool {
                    false
                }
            }
            return Self::with(|| {
                Computer::new(Ready::default).with(pencil::BY, || pencil::Pencil(NoKeyboard))
            });
        }
        #[cfg(target_os = "macos")]
        return Self::with(|| Computer::new(mac::ready));
        #[cfg(not(any(windows, target_os = "macos")))]
        Self::with(|| Computer::new(Ready::default))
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
            microphones: Arc::new(|| None),
        }
    }

    fn turning_off(
        mut self,
        microphones: impl Fn() -> Option<Box<dyn Card>> + Send + Sync + 'static,
    ) -> Self {
        self.microphones = Arc::new(microphones);
        self
    }

    /// The buttons of this Mac. Only `main` makes them, so nothing built on
    /// this library changes its sound, opens or presses anything by itself.
    #[cfg(target_os = "macos")]
    pub(crate) fn of_this_mac() -> Self {
        Self::with(mac::computer).turning_off(mac::microphones)
    }

    /// The buttons of a computer that is always the same.
    #[doc(hidden)]
    pub fn sample() -> Self {
        let deck = Self::with(sample::computer);
        deck.obs.pretend(sample::obs());
        deck
    }

    /// [`Self::sample`], whose button turned the microphone off. `stuck`: it
    /// can't be turned on.
    #[doc(hidden)]
    pub fn sample_with_the_microphone_off(stuck: bool) -> Self {
        Self::sample_with_a_microphone(Arc::new(AtomicBool::new(true)), stuck)
    }

    /// The same, for as long as it is `off`.
    #[doc(hidden)]
    pub fn sample_with_a_microphone(off: Arc<AtomicBool>, stuck: bool) -> Self {
        let microphone = move || Some(sample::microphone(Arc::clone(&off), stuck));
        Self::sample().turning_off(microphone)
    }

    /// A device shows the buttons, and nothing else if `full`. None for one
    /// that can't be told to change that.
    #[doc(hidden)]
    pub fn sample_on_a_device(&self, full: Option<bool>) {
        let mut state = self.state.lock();
        state.talks.entry(1).or_default().pretend(full);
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
            state.look_again();
        }
        state.window = shown;
    }

    /// Whether the buttons are all the device shows, or will be. None without
    /// a device that can be told.
    pub fn fills_the_device(&self) -> Option<bool> {
        let state = self.state.lock();
        state.talks.values().find_map(Conversation::full)
    }

    /// Makes the buttons all the device shows, or brings its screen back.
    pub fn fill_the_device(&self, full: bool) {
        let now = Instant::now();
        let mut state = self.state.lock();
        if state.talks.values().any(|talk| talk.full() == Some(!full)) {
            state.full_wish = Some((full, now));
            state.tell_full(now);
        }
        drop(state);
        self.changed.notify_one();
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
                slot: button.slot,
                what: button.what.clone(),
                form: Form::of(&button.what),
                name: name_of(button, face),
                renamed: button.name.is_some(),
                action: face.map_or_else(unknown, |face| face.name.clone()),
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
                    grid: page.grid,
                    buttons: page.buttons.iter().map(button).collect(),
                })
                .collect(),
            groups: state.groups().cloned().collect(),
            can_undo: !state.before.is_empty(),
            unsaved: state.unsaved,
            on_a_device: state.talks.values().any(Conversation::looks),
        }
    }

    /// Changes the pages, for whoever asks. It is on the device and saved
    /// right after; [`View::unsaved`] says when it couldn't be.
    pub fn change(&self, change: Change) -> Result<(), Refused> {
        self.state.lock().change(change)
    }

    // ── An agent ───────────────────────────────────────────────────────────

    /// An agent asked at `asked`. True once the pages are there and every
    /// source has looked at the computer since.
    pub(crate) fn ready_for_an_agent(self: &Arc<Self>, asked: Instant) -> bool {
        let mut state = self.state.lock();
        self.start(&mut state);
        if state.asked.is_none_or(|before| before < asked) {
            state.asked = Some(asked);
            state.look_again();
        }
        let fresh = |helper: &Helper| helper.offered.is_some_and(|at| at >= asked);
        state.book.is_some() && state.helpers.iter().all(fresh)
    }

    /// As [`Self::change`], and says what became of the buttons.
    pub(crate) fn change_for_an_agent(&self, change: Change) -> Result<Rearranged, Refused> {
        self.state.lock().rearrange(change)
    }

    /// How many buttons [`Self::take_back`] would change now. None while the
    /// pages aren't there yet.
    pub(crate) fn can_take_back(
        self: &Arc<Self>,
        what: &Rearranged,
    ) -> Option<Result<usize, Refused>> {
        let mut state = self.state.lock();
        self.start(&mut state);
        let book = state.book.as_ref()?;
        Some(book.taken_back(what).map(|_| book.standing(what).len()))
    }

    /// Whether the button still is as the change left it. None while nobody
    /// has looked at the pages.
    pub(crate) fn is_as_left(&self, changed: &Changed) -> Option<bool> {
        let state = self.state.lock();
        Some(state.book.as_ref()?.is_as_left(changed))
    }

    /// Takes back what an agent changed. Buttons that are no longer as it left
    /// them stay, and [`Refused::NothingToUndo`] says that all of them do. One
    /// that is there again has a new number: its old one, and that.
    pub(crate) fn take_back(&self, what: &Rearranged) -> Result<Vec<(u32, u32)>, Refused> {
        self.state.lock().take_back(what)
    }

    /// The buttons someone changed here or on a device since the last call.
    pub(crate) fn take_touched(&self) -> Vec<u32> {
        std::mem::take(&mut self.state.lock().touched)
    }

    /// Presses a button from here, as it is now.
    pub fn press(&self, button: u32, part: Part) {
        let state = self.state.lock();
        let found = state.book.as_ref().and_then(|book| book.button(button));
        let found = found.filter(|button| button.what.by != pencil::BY);
        let face = state.faces.get(&button);
        let press = Press {
            saw: face.and_then(|face| face.now.tap).map(String::from),
            ..Press::on(part)
        };
        if let Some(found) = found {
            // The window shows nothing about it, so the log is enough.
            let _ = state.press(found.what.clone(), press, None);
        }
    }

    /// Opens OBS, if it is among the programs here.
    pub(crate) fn open_obs(&self) {
        let state = self.state.lock();
        if let Some(what) = state.program_of_obs() {
            let _ = state.press(what, Press::on(Part::Middle), None);
        }
    }

    /// OBS is among the programs here.
    pub(crate) fn has_obs(&self) -> bool {
        self.state.lock().program_of_obs().is_some()
    }

    /// Whether a microphone is off because of a button, now that the program
    /// ends. If the computer doesn't say, it is as noted.
    pub fn keeps_a_microphone_off(&self) -> bool {
        self.ask_microphones(|card| card.is_some_and(Card::keeps_off))
            .unwrap_or(true)
    }

    /// Turns on the microphones a button turned off, and no other.
    pub fn turn_microphones_on(&self) -> bool {
        self.ask_microphones(|card| card.is_none_or(|card| card.mute_mic(false)))
            .unwrap_or(false)
    }

    /// On a thread of its own, which nobody waits for if it gets stuck.
    fn ask_microphones(
        &self,
        ask: impl FnOnce(Option<&mut dyn Card>) -> bool + Send + 'static,
    ) -> Option<bool> {
        let microphones = Arc::clone(&self.microphones);
        let (tell, told) = mpsc::channel();
        std::thread::Builder::new()
            .name("deck microphones".into())
            .spawn(move || {
                let mut card = microphones();
                let _ = tell.send(ask(card.as_deref_mut().map(|card| card as &mut dyn Card)));
            })
            .ok()?;
        told.recv_timeout(SOUND_ANSWERS).ok()
    }

    // ── The device ─────────────────────────────────────────────────────────

    /// Takes in what the device of `session` sent. `lateness` says how much
    /// longer than usual something sent at that time of the device's clock
    /// took. `controls`: its owner lets it control this computer, which its
    /// Pencil's menu needs.
    pub(crate) fn hear(
        self: &Arc<Self>,
        session: u32,
        talk: Talk,
        now: Instant,
        controls: bool,
        mut lateness: impl FnMut(u64) -> Option<Duration>,
    ) {
        let mut state = self.state.lock();
        let state = &mut *state;
        self.start(state);
        let talks = state.talks.entry(session).or_default();
        talks.may_control(controls);
        let messages = talks.end.hear(talk, now);
        for message in messages {
            match serde_json::from_slice(&message) {
                Ok(heard) => state.take_in(session, heard, now, &mut lateness),
                Err(error) => debug!(%error, "The device said something unknown about its buttons"),
            }
        }
        // Even an answer without words has to go out.
        self.changed.notify_one();
    }

    /// Something is to be sent to the device.
    pub(crate) async fn changed(&self) {
        self.changed.notified().await;
    }

    /// When [`Self::next`] has a datagram for one of `sessions`, the only
    /// ones there are. The talks of all others end here: nothing of one goes
    /// on in the next, and nothing is ever due that can't be sent.
    pub(crate) fn due(&self, sessions: impl IntoIterator<Item = u32>) -> Option<Instant> {
        let sessions: Vec<_> = sessions.into_iter().collect();
        let mut state = self.state.lock();
        state.talks.retain(|session, _| sessions.contains(session));
        state.talks.values().filter_map(|t| t.end.due()).min()
    }

    pub(crate) fn next(&self, session: u32, now: Instant) -> Option<Talk> {
        self.state.lock().talks.get_mut(&session)?.end.next(now)
    }

    /// The right-clicks chosen in the Pencil's menu since the last call. Each
    /// is answered with [`Self::clicked`].
    pub(crate) fn take_clicks(&self) -> Vec<(Instant, pencil::Click)> {
        std::mem::take(&mut self.state.lock().clicks)
    }

    #[cfg(all(test, not(windows)))]
    pub(crate) fn pretend_click(&self, session: u32, tip: pencil::Tip, pressed: Instant) {
        let click = pencil::Click { session, n: 1, tip };
        let mut state = self.state.lock();
        state.talks.entry(session).or_default();
        state.clicks.push((pressed, click));
    }

    /// Whether the right-click went out. Its place may be gone.
    pub(crate) fn clicked(&self, click: pencil::Click, went_out: bool) {
        let result = went_out
            .then_some(())
            .ok_or_else(|| say("The right-click didn't go through. Try again."));
        self.answer(click.session, click.n, result);
    }

    // ── The work ───────────────────────────────────────────────────────────

    /// Starts the deck's thread, the first time.
    fn start(self: &Arc<Self>, state: &mut State) {
        state.nudge.get_or_insert_with(|| {
            let (nudge, nudges) = mpsc::channel();
            let deck = Arc::downgrade(self);
            std::thread::Builder::new()
                .name("deck".into())
                .spawn(move || work::run(&deck, &nudges))
                .expect("a thread for the deck");
            nudge
        });
    }
}

impl State {
    /// What can be on a page.
    fn groups(&self) -> impl Iterator<Item = &Group> {
        let helpers = self.helpers.iter();
        let helpers = helpers.filter(|helper| helper.by != pencil::BY);
        helpers.flat_map(|helper| helper.groups.iter())
    }

    /// What can be in the Pencil's menu.
    fn ring_offers(&self) -> impl Iterator<Item = &Offer> {
        let groups = self.helpers.iter().flat_map(|helper| helper.groups.iter());
        let offers = groups.flat_map(|group| &group.offers);
        offers.filter(|offer| pencil::takes(&offer.what))
    }

    fn offers(&self) -> impl Iterator<Item = &Offer> {
        self.groups().flat_map(|group| &group.offers)
    }

    /// For whoever holds the window or the device.
    fn change(&mut self, change: Change) -> Result<(), Refused> {
        let buttons = if change == Change::Undo {
            let book = self.book.as_mut().ok_or(Refused::Gone)?;
            let step = self.before.pop().ok_or(Refused::NothingToUndo)?;
            book.go_back(step.book);
            self.changed_here();
            step.buttons
        } else {
            let changed = self.rearrange(change)?.buttons;
            changed.iter().map(|changed| changed.button).collect()
        };
        self.touched.extend(buttons);
        Ok(())
    }

    fn change_ring(&mut self, change: pencil::Change) -> Result<(), Refused> {
        let book = self.book.as_mut().ok_or(Refused::Gone)?;
        book.change_ring(change)?;
        self.changed_here();
        Ok(())
    }

    fn rearrange(&mut self, change: Change) -> Result<Rearranged, Refused> {
        let book = self.book.as_mut().ok_or(Refused::Gone)?;
        let before = book.clone();
        book.change(change.clone())?;
        let old = |page: &u32| before.pages.iter().any(|before| before.id == *page);
        let pages = book.pages.iter().map(|page| page.id);
        let mut done = Rearranged {
            buttons: book.changed_by(&change, &before),
            pages: pages.filter(|page| !old(page)).collect(),
        };
        self.step(before, &done.buttons);
        for changed in &mut done.buttons {
            let face = self.faces.get(&changed.button);
            for placed in changed.before.iter_mut().chain(&mut changed.after) {
                placed.name = name_of(&placed.button, face).spoken(i18n::active());
            }
        }
        Ok(done)
    }

    fn take_back(&mut self, what: &Rearranged) -> Result<Vec<(u32, u32)>, Refused> {
        let book = self.book.as_mut().ok_or(Refused::Gone)?;
        let standing = book.standing(what);
        let back = book.taken_back(what)?;
        let before = std::mem::replace(book, back.book);
        for (old, new) in &back.numbers {
            let face = self.faces.get(old).cloned();
            self.faces.extend(face.map(|face| (*new, face)));
        }
        self.step(before, &standing);
        Ok(back.numbers)
    }

    /// The pages were `before` until just now.
    fn step(&mut self, before: Book, changed: &[Changed]) {
        self.before.push(Step {
            book: before,
            buttons: changed.iter().map(|changed| changed.button).collect(),
        });
        if self.before.len() > UNDO_STEPS {
            self.before.remove(0);
        }
        self.changed_here();
    }

    fn changed_here(&mut self) {
        // The face of an offer is known already, so a new button isn't blank
        // until the next look.
        let buttons = self.book.iter().flat_map(Book::all);
        let blank = buttons.filter(|button| !self.faces.contains_key(&button.id));
        let faces = blank.filter_map(|button| {
            let mut offers = self.offers().chain(self.ring_offers());
            let offer = offers.find(|offer| offer.what == button.what)?;
            Some((button.id, offer.face.clone()))
        });
        let faces: Vec<_> = faces.collect();
        self.faces.extend(faces);
        self.to_save = true;
        self.look_again();
    }

    fn program_of_obs(&self) -> Option<Do> {
        let mut programs = self.offers().map(|offer| &offer.what);
        let name = |what: &&Do| {
            what.text("name")
                .is_some_and(|n| n.starts_with("OBS Studio"))
        };
        programs.find(name).cloned()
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

impl Do {
    /// The name of the page it opens, and its port if it has one.
    pub(crate) fn page_host(&self) -> Option<&str> {
        self.text("address").and_then(open::host_of)
    }

    /// What a press touches, in one word for an agent.
    pub(crate) fn touches(&self) -> &'static str {
        match (self.by.as_str(), self.what.as_str()) {
            ("sound", "microphone" | "default_microphone") | ("obs", "mute") => "microphone",
            ("sound", _) => "sound",
            ("music", _) => "music",
            ("open", "folder") => "folder",
            ("open", "web") => "web_page",
            ("open", _) => "program",
            ("keys", _) => "keyboard",
            ("obs", _) => "obs",
            _ => "other",
        }
    }
}

/// What a press does, in a sentence. `name` is the action's own.
pub fn does(what: &Do, name: &Words, lang: Lang) -> Words {
    match (what.by.as_str(), what.what.as_str()) {
        ("sound", "volume") => say("Louder, quieter, off and on"),
        ("sound", "microphone") => say("Turns your microphone off and on"),
        ("sound", "default_microphone") => say("Mutes or unmutes only the default microphone"),
        ("sound", "mute") => say("Turns the sound off and on"),
        ("music", "player") => say("Play, pause and change the title"),
        ("open", _) => say_with("Opens {name}", &[("name", &name.spoken(lang))]),
        ("keys", _) => keys::does(what, lang),
        ("obs", _) => obs::does(what),
        (pencil::BY, _) => pencil::does(what, lang),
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
            Self::NoRoom => say("There isn't enough space here. Choose another spot or grid size."),
            Self::TooManyPages => say("There are no more pages."),
            Self::LastPage => say("The last page stays."),
            Self::NothingToUndo => say("Nothing to undo."),
            Self::UnknownPicture => say("This picture isn't available."),
            Self::RingFull => say("The menu is full."),
            Self::RingSmallest => say("The menu keeps at least four."),
        }
    }
}

/// The sentence for a change that couldn't be written.
pub fn not_saved() -> Words {
    say("This change couldn't be saved. It is gone when EternalMonitor starts again.")
}

fn too_late() -> Words {
    say("That came too late, so nothing happened.")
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
