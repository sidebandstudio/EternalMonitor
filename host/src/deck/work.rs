//! The threads behind the buttons.
//!
//! Every source has one of its own, so a player that doesn't answer or a
//! program that takes its time holds up no other button. The deck's own
//! thread writes the file, looks whether the computer is locked, and says so
//! when a source has gone quiet. All of them sleep while nobody looks.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use parking_lot::MutexGuard;
use tracing::{debug, info};

use super::book::{Book, Shelf};
use super::source::{no_answer, say, Do, Face, Group, Look, Now, Press, Source, Words};
use super::{obs, unknown, unknown_face, Deck, Ready, State};

/// How often the computer is looked at while someone sees the buttons.
pub(super) const LOOK: Duration = Duration::from_millis(250);
/// Older presses are dropped: whoever pressed has given up by then, and may
/// have pressed again.
const TOO_LATE: Duration = Duration::from_secs(2);
/// A source that takes this long for one look or one press is quiet.
const QUIET: Duration = Duration::from_secs(3);
/// The first page waits this long for what the sources suggest.
const FIRST: Duration = Duration::from_secs(6);

type Make = Box<dyn FnOnce() -> Box<dyn Source> + Send>;
type IsReady = Arc<dyn Fn() -> Ready + Send + Sync>;

/// What the deck needs of the computer it runs on.
pub(crate) struct Computer {
    /// Their names in the file, and how to make them.
    sources: Vec<(&'static str, Make)>,
    ready: IsReady,
}

impl Computer {
    pub fn new(ready: impl Fn() -> Ready + Send + Sync + 'static) -> Self {
        Self {
            sources: Vec::new(),
            ready: Arc::new(ready),
        }
    }

    /// `make` is called on the thread the source stays on.
    pub fn with<S: Source + 'static>(
        mut self,
        by: &'static str,
        make: impl FnOnce() -> S + Send + 'static,
    ) -> Self {
        self.sources.push((by, Box::new(|| Box::new(make()))));
        self
    }
}

/// One source's thread, as the deck knows it.
pub(super) struct Helper {
    pub by: &'static str,
    ask: Sender<Ask>,
    /// What it offered last, and when. Another list only when it changed.
    pub groups: Arc<Vec<Group>>,
    pub offered: Option<Instant>,
    /// Since when it has been at one thing.
    busy: Option<Instant>,
}

pub(super) enum Ask {
    /// Look again: something changed, or someone looks now.
    Look,
    Press {
        what: Do,
        press: Press,
        /// The session and number of who hears what came of it.
        answer: Option<(u32, u32)>,
    },
    /// The program ends. Whoever waits hears when it is done.
    End(Sender<()>),
}

impl Helper {
    /// Its thread ends with the deck or the program, so it hears this as long
    /// as it matters.
    pub fn ask(&self, ask: Ask) {
        let _ = self.ask.send(ask);
    }
}

/// The next one of `asks`, or none when it is time to look again. An error
/// when nobody is left who could ask.
fn next<T>(asks: &Receiver<T>, watched: bool) -> Result<Option<T>, ()> {
    if !watched {
        return asks.recv().map(Some).map_err(drop);
    }
    match asks.recv_timeout(LOOK) {
        Ok(ask) => Ok(Some(ask)),
        Err(RecvTimeoutError::Timeout) => Ok(None),
        Err(RecvTimeoutError::Disconnected) => Err(()),
    }
}

/// The deck's own thread. It ends with the deck.
pub(super) fn run(deck: &Weak<Deck>, nudges: &Receiver<()>) {
    let Some((mut shelf, ready)) = deck.upgrade().map(|deck| set_up(&deck)) else {
        return;
    };
    let mut watched = true;
    while next(nudges, watched).is_ok() {
        let _ = nudges.try_iter().count();
        let Some(deck) = deck.upgrade() else { return };
        watched = deck.look_after(ready());
        deck.save(&mut shelf);
    }
}

/// Starts the sources and brings the pages.
fn set_up(deck: &Arc<Deck>) -> (Shelf, IsReady) {
    let link = Arc::clone(&deck.obs);
    let Computer { sources, ready } = (deck.meet)().with("obs", || obs::Obs::new(link));
    let mut shelf = std::mem::take(&mut deck.state.lock().shelf);
    let read = shelf.read();
    let (tell, told) = mpsc::channel();
    let count = sources.len();
    for (place, (by, make)) in sources.into_iter().enumerate() {
        let (ask, asks) = mpsc::channel();
        deck.state.lock().helpers.push(Helper {
            by,
            ask,
            groups: Arc::default(),
            offered: None,
            busy: Some(Instant::now()),
        });
        let first = read.is_none().then(|| (place, tell.clone()));
        let (deck, ready) = (Arc::downgrade(deck), Arc::clone(&ready));
        std::thread::Builder::new()
            .name(format!("deck {by}"))
            .spawn(move || help(&deck, by, make, first, &asks, &ready))
            .expect("a thread for a source of buttons");
    }
    let book = read.unwrap_or_else(|| {
        let until = Instant::now() + FIRST;
        let mut first = vec![Vec::new(); count];
        for _ in 0..count {
            let left = until.saturating_duration_since(Instant::now());
            let Ok((place, what)) = told.recv_timeout(left) else {
                break;
            };
            first[place] = what;
        }
        Book::new(first.concat())
    });
    info!(
        pages = book.pages.len(),
        buttons = book.buttons().count(),
        "The deck is ready"
    );
    let computer = crate::discovery::hostname().unwrap_or_default();
    let mut state = deck.state.lock();
    state.book = Some(book);
    state.computer = computer;
    state.look_again();
    drop(state);
    (shelf, ready)
}

type First = Option<(usize, Sender<(usize, Vec<Do>)>)>;

/// The thread of one source. It ends with the deck.
fn help(
    deck: &Weak<Deck>,
    by: &'static str,
    make: Make,
    first: First,
    asks: &Receiver<Ask>,
    ready: &IsReady,
) {
    let mut source = make();
    if let Some((place, tell)) = first {
        // Nobody waits any more if it took too long.
        let _ = tell.send((place, source.first()));
    }
    if let Some(deck) = deck.upgrade() {
        deck.busy(by, None);
    }
    let mut watched = true;
    while let Ok(ask) = next(asks, watched) {
        let Some(deck) = deck.upgrade() else { return };
        // What piled up meanwhile is done in order, then looked at once.
        for ask in ask.into_iter().chain(asks.try_iter()) {
            match ask {
                Ask::Look => {}
                Ask::Press {
                    what,
                    press,
                    answer,
                } => {
                    deck.busy(by, Some(Instant::now()));
                    deck.carry_out(&mut *source, &what, &press, answer, ready);
                }
                Ask::End(done) => {
                    source.end();
                    let _ = done.send(());
                    return;
                }
            }
        }
        deck.busy(by, Some(Instant::now()));
        watched = deck.look(by, &mut *source);
        deck.busy(by, None);
    }
}

impl Deck {
    /// The program ends. Waits no longer than `most` for a source that
    /// doesn't answer.
    pub fn finish(&self, most: Duration) {
        let (tell, told) = mpsc::channel();
        for helper in &self.state.lock().helpers {
            helper.ask(Ask::End(tell.clone()));
        }
        drop(tell);
        let until = Instant::now() + most;
        // An error is the last one done, or the end of the time.
        while told
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .is_ok()
        {}
    }

    fn busy(&self, by: &str, since: Option<Instant>) {
        if let Some(helper) = self.state.lock().helper(by) {
            helper.busy = since;
        }
    }

    /// Carries out a press, unless whoever pressed can't mean it any more.
    fn carry_out(
        &self,
        source: &mut dyn Source,
        what: &Do,
        press: &Press,
        answer: Option<(u32, u32)>,
        ready: &IsReady,
    ) {
        let session = answer.map(|(session, _)| session);
        let result = if let Some(why) = ready().says() {
            Err(why)
        } else if session.is_some_and(|session| !self.talks_with(session)) {
            info!(what = %what.what, "A press came to nothing: its connection is over");
            return;
        } else if press.at.elapsed() > TOO_LATE {
            Err(say("That came too late, so nothing happened."))
        } else {
            source.press(what, press)
        };
        info!(by = %what.by, what = %what.what, part = ?press.part, ok = result.is_ok(), "A button was pressed");
        if let Some((session, n)) = answer {
            self.answer(session, n, result);
        }
    }

    fn talks_with(&self, session: u32) -> bool {
        self.state.lock().talks.contains_key(&session)
    }

    fn answer(&self, session: u32, n: u32, result: Result<(), Words>) {
        if let Some(talk) = self.state.lock().talks.get_mut(&session) {
            talk.done(n, result);
        }
        self.changed.notify_one();
    }

    /// Looks at one source's buttons and says what changed. Returns whether
    /// anyone still wants to know.
    fn look(&self, by: &'static str, source: &mut dyn Source) -> bool {
        let Some((buttons, offers)) = self.state.lock().wanted(by) else {
            return false;
        };
        let started = Instant::now();
        source.refresh();
        let faces: HashMap<_, _> = buttons
            .iter()
            .map(|(id, what)| (*id, source.face(what)))
            .collect();
        let groups = offers.then(|| source.offers());

        let mut state = self.state.lock();
        let mut changed = faces
            .iter()
            .any(|(id, face)| state.faces.get(id) != Some(face));
        state.faces.extend(faces);
        if let (Some(helper), Some(groups)) = (state.helper(by), groups) {
            if *helper.groups != groups {
                changed = true;
                helper.groups = Arc::new(groups);
            }
            helper.offered = Some(started);
        }
        self.tell(state, changed)
    }

    /// What no source does. Returns whether anyone still wants to know.
    fn look_after(&self, ready: Ready) -> bool {
        let mut state = self.state.lock();
        if !state.watched() {
            return false;
        }
        let mut changed = state.ready != ready;
        state.ready = ready;
        changed |= state.fill_in();
        self.tell(state, changed)
    }

    fn tell(&self, mut state: MutexGuard<'_, State>, changed: bool) -> bool {
        let lists = state.tell();
        if let Some(wake) = state.wake.as_ref().filter(|_| changed && state.window) {
            wake();
        }
        let watched = state.watched();
        drop(state);
        // Of thousands of programs one takes a while, and whoever sends the
        // picture waits for the lock.
        for list in lists {
            let said = list.said();
            self.state.lock().tell_list(&list, said);
        }
        self.changed.notify_one();
        watched
    }

    /// Writes the pages, if they changed. Never under the lock: whoever
    /// sends the picture waits for that.
    fn save(&self, shelf: &mut Shelf) {
        let Some(book) = self.state.lock().take_changed() else {
            return;
        };
        let saved = shelf.write(&book);
        let mut state = self.state.lock();
        let before = std::mem::replace(&mut state.unsaved, !saved);
        if !saved {
            state.tell_unsaved();
        }
        self.tell(state, !saved || before);
    }
}

impl State {
    pub(super) fn helper(&mut self, by: &str) -> Option<&mut Helper> {
        self.helpers.iter_mut().find(|helper| helper.by == by)
    }

    /// Everyone looks at the computer again, and at what changed here.
    pub(super) fn look_again(&self) {
        if let Some(nudge) = &self.nudge {
            let _ = nudge.send(());
        }
        for helper in &self.helpers {
            helper.ask(Ask::Look);
        }
    }

    /// The buttons a source looks at, and whether its offers are wanted.
    /// None when nobody looks.
    fn wanted(&self, by: &str) -> Option<(Vec<(u32, Do)>, bool)> {
        if !self.watched() {
            return None;
        }
        let buttons = self.book.iter().flat_map(Book::buttons);
        let buttons = buttons
            .filter(|button| button.what.by == by)
            .map(|button| (button.id, button.what.clone()));
        let offers = self.window || self.talks.values().any(|talk| talk.finds());
        Some((buttons.collect(), offers))
    }

    /// The faces no source brings: of a source that went quiet, and of
    /// buttons this version doesn't know. Those of buttons that are gone go.
    fn fill_in(&mut self) -> bool {
        let Some(book) = &self.book else { return false };
        let mut faces = HashMap::new();
        let mut changed = false;
        for button in book.buttons() {
            let before = self.faces.remove(&button.id);
            let helper = self.helpers.iter().find(|h| h.by == button.what.by);
            let quiet = helper.map(|h| h.busy.is_some_and(|since| since.elapsed() > QUIET));
            let now = match (quiet, &before) {
                (Some(false), _) => before,
                (Some(true), face) => {
                    let name = || button.what.text("name").unwrap_or_default().into();
                    let face = face.clone();
                    let face = face.unwrap_or_else(|| Face::new("program", Words::Name(name())));
                    let now = Now::new(Look::Gone, no_answer());
                    if face.now != now {
                        debug!(by = %button.what.by, "A source of buttons doesn't answer");
                        changed = true;
                    }
                    Some(Face { now, ..face })
                }
                (None, Some(_)) => before,
                (None, None) => {
                    changed = true;
                    Some(unknown_face())
                }
            };
            faces.extend(now.map(|face| (button.id, face)));
        }
        self.faces = faces;
        changed
    }

    fn take_changed(&mut self) -> Option<Book> {
        std::mem::take(&mut self.to_save)
            .then(|| self.book.clone())
            .flatten()
    }

    /// Sends a press to its source.
    pub(super) fn press(
        &self,
        what: Do,
        press: Press,
        answer: Option<(u32, u32)>,
    ) -> Result<(), Words> {
        let helper = self.helpers.iter().find(|helper| helper.by == what.by);
        helper.ok_or_else(unknown)?.ask(Ask::Press {
            what,
            press,
            answer,
        });
        Ok(())
    }
}
