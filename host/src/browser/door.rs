//! The PC's invitation and the lifetime of a hosted browser connection.
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tokio::sync::watch;

use super::login::{Login, Refusal};
use super::peer::now;
use super::saved::{Book, Record, SavedBrowser};
use crate::ipads::now_s;
use crate::pairing::{new_token, random_code, token_hex};

const LIFETIME: Duration = Duration::from_secs(180);
const TRIES: u8 = 4;

pub struct Invitation {
    pub code: String,
    pub address: String,
    pub qr: String,
    pub remaining: Duration,
    /// Whether this invitation allows control.
    pub control: bool,
}

struct Card {
    room: String,
    code: String,
    until: Instant,
    next: Instant,
    tries: u8,
    control: bool,
}

pub(super) type End = Option<&'static str>;

struct View {
    id: [u8; 16],
    name: String,
    end: watch::Sender<End>,
}

#[derive(Default)]
struct State {
    book: Book,
    book_token: [u8; 16],
    enabled: bool,
    origin: Option<String>,
    retry: [Option<Instant>; 2],
    token: [u8; 16],
    card: Option<Card>,
    connecting: Option<watch::Sender<End>>,
    view: Option<View>,
    generation: u64,
}

impl State {
    fn withdraw(&mut self) {
        self.card = None;
        if let Some(connecting) = self.connecting.take() {
            connecting.send_replace(Some("disconnected"));
        }
    }

    fn disconnect(&mut self, reason: &'static str) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(view) = self.view.take() {
            view.end.send_replace(Some(reason));
        }
    }

    fn card(&mut self, at: Instant) -> Option<&mut Card> {
        if self.card.as_ref().is_some_and(|card| at >= card.until) {
            self.card = None;
        }
        self.card.as_mut()
    }

    fn status(&self) -> &'static str {
        if !self.enabled {
            "off"
        } else if self.token == [0; 16] {
            "pairing_off"
        } else if self.origin.is_none() {
            "unavailable"
        } else {
            "ready"
        }
    }
}

#[derive(Clone, Default)]
pub struct Door {
    state: Arc<Mutex<State>>,
    // Take this before copying the list, through publishing the written copy.
    // Reading the card or ending a view never has to wait for a file.
    writer: Arc<Mutex<()>>,
}

impl Door {
    pub(crate) fn pairing(&self, book_token: [u8; 16], required: bool) {
        let mut state = self.state.lock();
        let token = if required { book_token } else { [0; 16] };
        if state.token != token || state.book_token != book_token {
            let reason = if book_token == state.book_token {
                "disconnected"
            } else {
                "pairing_changed"
            };
            state.disconnect(reason);
            state.withdraw();
            state.token = token;
            if book_token != state.book_token {
                state.book.clear();
                state.book_token = book_token;
            }
        }
    }

    pub(super) fn open_book(&self) {
        let _writer = self.writer.lock();
        let token = self.state.lock().book_token;
        if token == [0; 16] {
            return;
        }
        let book = Book::load(crate::settings::app_data_dir(), &token);
        self.publish(book, token);
    }

    fn publish(&self, book: Book, token: [u8; 16]) {
        let mut state = self.state.lock();
        if token == state.book_token {
            state.book = book;
        }
    }

    pub fn saved(&self) -> Vec<SavedBrowser> {
        self.state
            .lock()
            .book
            .listed(now_s())
            .map(|r| r.info.clone())
            .collect()
    }

    pub fn remove(&self, id: Option<[u8; 16]>) -> bool {
        let _writer = self.writer.lock();
        let mut state = self.state.lock();
        let token = state.book_token;
        state.withdraw();
        if state
            .view
            .as_ref()
            .is_some_and(|v| id.is_none_or(|id| id == v.id))
        {
            state.disconnect("pairing_changed");
        } else {
            state.generation = state.generation.wrapping_add(1);
        }
        state.book.mark_removed(id);
        let mut book = state.book.clone();
        drop(state);
        if book.write_removals(&token).is_none() {
            return false;
        }
        self.publish(book, token);
        true
    }

    pub(super) fn configure(&self, origin: String) {
        self.state.lock().origin = Some(origin);
    }

    pub fn set_enabled(&self, enabled: bool) {
        let mut state = self.state.lock();
        state.enabled = enabled;
        if !enabled {
            state.withdraw();
            state.disconnect("disconnected");
        }
    }

    pub(super) fn reachable(&self, returning: bool, available: bool) {
        self.state.lock().retry[usize::from(returning)] =
            (!available).then(|| now() + Duration::from_secs(6));
    }

    pub fn status(&self) -> &'static str {
        let state = self.state.lock();
        let status = state.status();
        let listener = usize::from(state.card.is_none());
        if status == "ready" && state.retry[listener].is_some_and(|until| now() < until) {
            "unavailable"
        } else {
            status
        }
    }

    pub fn begin(&self) -> Result<Invitation, &'static str> {
        let at = now();
        let mut state = self.state.lock();
        if state.status() != "ready" {
            return Err(state.status());
        }
        let room = token_hex(&new_token().map_err(|_| "unavailable")?)[..8].to_owned();
        let code = format!("{:06}", random_code(0).map_err(|_| "unavailable")?);
        state.withdraw();
        state.card = Some(Card {
            room,
            code,
            until: at + LIFETIME,
            next: at,
            tries: 0,
            control: false,
        });
        drop(state);
        self.invitation().ok_or("unavailable")
    }

    pub fn invitation(&self) -> Option<Invitation> {
        let at = now();
        let mut state = self.state.lock();
        let origin = state.origin.clone()?;
        let card = state.card(at)?;
        let address = format!("{origin}/#{}", card.room);
        Some(Invitation {
            qr: format!("{address}.{}", card.code),
            address,
            code: card.code.clone(),
            remaining: card.until.saturating_duration_since(at),
            control: card.control,
        })
    }

    /// A new card only lets a browser watch until the PC says otherwise.
    pub fn allow_control(&self, control: bool) {
        if let Some(card) = self.state.lock().card(now()) {
            card.control = control;
        }
    }

    /// The window closes the card automatically when the screen is in use.
    pub fn cancel(&self) {
        self.state.lock().card = None;
    }

    /// The person at the PC chose Cancel while the card was open.
    pub fn withdraw(&self) {
        self.state.lock().withdraw();
    }

    pub fn disconnect(&self) {
        self.state.lock().disconnect("disconnected");
    }

    pub fn connected(&self) -> Option<String> {
        let state = self.state.lock();
        state
            .view
            .as_ref()
            .filter(|view| !view.end.is_closed())
            .map(|view| view.name.clone())
    }

    pub(super) fn rooms(&self, returning: bool) -> Vec<String> {
        let mut state = self.state.lock();
        if state.status() != "ready" {
            return vec![];
        }
        if returning {
            return state
                .book
                .valid(now_s())
                .map(|r| token_hex(&r.info.id))
                .collect();
        }
        state
            .card(now())
            .map(|card| vec![card.room.clone()])
            .unwrap_or_default()
    }

    pub(super) fn proof(&self, room: &str) -> Result<Proof, u8> {
        let at = now();
        let mut state = self.state.lock();
        let generation = state.generation;
        let token = state.token;
        if state.status() != "ready" {
            return Err(3);
        }
        if let Some(id) = crate::pairing::parse_token(room) {
            let record = state.book.find(&id, now_s()).ok_or(1u8)?;
            return Ok(Proof {
                door: self.clone(),
                room: room.into(),
                secret: record.key.clone(),
                token,
                generation,
                id,
                returning: true,
            });
        }
        let card = state.card(at).filter(|card| card.room == room).ok_or(3)?;
        if at < card.next {
            return Err(2);
        }
        if card.tries >= TRIES {
            state.card = None;
            return Err(3);
        }
        card.tries += 1;
        card.next = at + Duration::from_secs(1 << (card.tries - 1));
        Ok(Proof {
            door: self.clone(),
            room: room.into(),
            secret: card.code.clone(),
            returning: false,
            token,
            generation,
            id: new_token().map_err(|_| 5u8)?,
        })
    }
}

pub(super) struct Proof {
    door: Door,
    room: String,
    pub secret: String,
    returning: bool,
    token: [u8; 16],
    generation: u64,
    id: [u8; 16],
}

impl Proof {
    pub fn failed(&self) {
        let mut state = self.door.state.lock();
        if state
            .card(now())
            .is_some_and(|card| card.room == self.room && card.tries >= TRIES)
        {
            state.card = None;
        }
    }

    pub fn accept(self) -> Option<(Access, watch::Receiver<End>)> {
        let mut state = self.door.state.lock();
        if state.generation != self.generation {
            return None;
        }
        let (end, closed) = watch::channel(None);
        let control = if self.returning {
            state.book.find(&self.id, now_s())?.info.control
        } else {
            let card = state.card(now()).filter(|card| card.room == self.room)?;
            let control = card.control;
            state.card = None;
            state.connecting = Some(end.clone());
            control
        };
        drop(state);
        Some((
            Access {
                proof: self,
                control,
                end,
                details: Mutex::default(),
            },
            closed,
        ))
    }
}

// The existing session task reads the verified identity only during login.
// The view it starts keeps only its own close notification.
tokio::task_local! {
    pub(super) static ACCESS: Access;
}

pub(super) struct Access {
    proof: Proof,
    control: bool,
    end: watch::Sender<End>,
    details: Mutex<Option<(String, bool)>>,
}

impl Access {
    pub fn identity(&self, login: &Login, token: &[u8; 16]) -> Result<[u8; 16], Refusal> {
        let proof = &self.proof;
        let generation = proof.door.state.lock().generation;
        if proof.token != *token || generation != proof.generation || self.end.borrow().is_some() {
            return Err(Refusal::SavedExpired);
        }
        *self.details.lock() = Some((login.name(), login.remember));
        Ok(proof.id)
    }

    pub fn control(&self) -> bool {
        self.control
    }

    pub fn ready(&self, greeting: &mut serde_json::Value) -> bool {
        match self.finish() {
            Ok(saved) => greeting["saved"] = saved,
            Err("saving_failed") => greeting["savingFailed"] = true.into(),
            Err(reason) => {
                self.end.send_replace(Some(reason));
                return false;
            }
        }
        self.end.borrow().is_none()
    }

    fn finish(&self) -> Result<serde_json::Value, &'static str> {
        let (name, remember) = self.details.lock().take().ok_or("bad_request")?;
        let proof = &self.proof;
        let _writer = proof.door.writer.lock();
        let mut state = proof.door.state.lock();
        if state.generation != proof.generation || self.end.borrow().is_some() {
            return Err("pairing_changed");
        }
        let at = now_s();
        let returning = if proof.returning {
            Some(
                state
                    .book
                    .find(&proof.id, at)
                    .ok_or("saved_expired")?
                    .clone(),
            )
        } else {
            state.connecting = None;
            None
        };
        if let Some(previous) = state.view.replace(View {
            id: proof.id,
            name: name.clone(),
            end: self.end.clone(),
        }) {
            previous.end.send_replace(Some("replaced"));
        }
        if proof.returning || remember {
            let mut book = state.book.clone();
            drop(state);
            let record = if let Some(mut record) = returning {
                record.info.last_used = at;
                record
            } else {
                let mut record = Record::new(proof.id, name, at).ok_or("saving_failed")?;
                record.info.control = self.control;
                record
            };
            let saved = serde_json::json!({"pass":token_hex(&proof.id), "credential":record.key});
            book.put(record, &proof.token).ok_or("saving_failed")?;
            proof.door.publish(book, proof.token);
            Ok(saved)
        } else {
            Ok(serde_json::Value::Null)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn enabled() -> Door {
        let door = Door::default();
        assert_eq!(door.status(), "off");
        door.configure("https://example.invalid".into());
        door.set_enabled(true);
        assert_eq!(door.status(), "pairing_off");
        door.pairing([1; 16], true);
        door
    }

    #[tokio::test(start_paused = true)]
    async fn an_open_card_recovers_with_the_service() {
        let door = enabled();
        let invite = door.begin().unwrap();
        door.reachable(false, false);
        assert_eq!(door.status(), "unavailable");
        assert_eq!(door.rooms(false).len(), 1);
        door.reachable(false, true);
        assert_eq!(door.status(), "ready");
        assert!(door.invitation().unwrap().address == invite.address);
    }

    #[tokio::test(start_paused = true)]
    async fn a_card_can_be_used_once_and_only_while_open() {
        let door = enabled();
        let card = door.begin().unwrap();
        assert_eq!(card.code.len(), 6);
        assert!(!card.address.contains(&format!(".{}", card.code)));
        let room = &door.rooms(false)[0];
        let proof = door.proof(room).unwrap();
        door.cancel();
        assert!(proof.accept().is_none());
        door.begin().unwrap();
        let room = &door.rooms(false)[0];
        let proof = door.proof(room).unwrap();
        tokio::time::advance(LIFETIME).await;
        assert!(proof.accept().is_none());
        assert!(door.invitation().is_none());
        door.begin().unwrap();
        let room = &door.rooms(false)[0];
        door.proof(room).unwrap().accept().unwrap();
        assert!(door.proof(room).is_err());
        assert!(door.invitation().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn each_attempt_waits_and_a_new_card_starts_fresh() {
        let door = enabled();
        door.begin().unwrap();
        let room = &door.rooms(false)[0];
        for i in 0..TRIES {
            door.proof(room).unwrap().failed();
            assert!(door.proof(room).is_err());
            tokio::time::advance(Duration::from_secs(1 << i)).await;
        }
        assert!(door.invitation().is_none());
        door.begin().unwrap();
        assert!(door.proof(&door.rooms(false)[0]).is_ok());
    }

    #[test]
    fn cancelling_or_replacing_a_code_ends_the_pending_view_only() {
        let door = enabled();
        let start = || {
            door.begin().unwrap();
            let (access, end) = door.proof(&door.rooms(false)[0]).unwrap().accept().unwrap();
            access.identity(&Login::default(), &[1; 16]).unwrap();
            (access, end)
        };
        let (first, watching) = start();
        door.cancel();
        first.finish().unwrap();
        for replace in [false, true] {
            let (pending, end) = start();
            if replace {
                door.begin().unwrap();
            } else {
                door.withdraw();
            }
            assert_eq!(*end.borrow(), Some("disconnected"));
            assert!(pending.finish().is_err());
            assert!(watching.borrow().is_none());
            assert_eq!(door.invitation().is_some(), replace);
        }
    }

    #[test]
    fn a_saved_browser_keeps_the_choice_on_the_card() {
        let door = enabled();
        for control in [true, false] {
            assert!(!door.begin().unwrap().control);
            let proof = door.proof(&door.rooms(false)[0]).unwrap();
            door.allow_control(control);
            let (access, _end) = proof.accept().unwrap();
            assert_eq!(access.control(), control);
            let login = Login {
                remember: true,
                input: !control,
                ..Default::default()
            };
            let id = access.identity(&login, &[1; 16]).unwrap();
            access.finish().unwrap();
            assert_eq!(door.saved().last().unwrap().control, control);
            let returning = door.proof(&token_hex(&id)).unwrap();
            assert_eq!(returning.accept().unwrap().0.control(), control);
        }
    }

    #[test]
    fn the_page_hears_when_the_pc_could_not_remember_it() {
        let door = enabled();
        door.state.lock().book = Book::load(None, &[1; 16]);
        door.begin().unwrap();
        let room = &door.rooms(false)[0];
        let (access, end) = door.proof(room).unwrap().accept().unwrap();
        let login = Login {
            remember: true,
            ..Default::default()
        };
        access.identity(&login, &[1; 16]).unwrap();
        let mut greeting = serde_json::json!({"ready": true, "saved": null});
        assert!(access.ready(&mut greeting));
        assert_eq!(greeting["savingFailed"], true);
        assert!(greeting["saved"].is_null());
        assert!(end.borrow().is_none());
        assert!(door.saved().is_empty());
        assert!(door.connected().is_some());
    }

    #[test]
    fn pausing_pairing_keeps_the_saved_list_but_resetting_clears_it() {
        let door = enabled();
        let record = Record::new([3; 16], "Chrome".into(), now_s()).unwrap();
        door.state.lock().book.put(record, &[1; 16]).unwrap();
        door.pairing([1; 16], false);
        assert_eq!(door.saved().len(), 1);
        assert!(door.rooms(true).is_empty());
        door.pairing([1; 16], true);
        assert_eq!(door.rooms(true).len(), 1);
        door.pairing([2; 16], false);
        assert!(door.saved().is_empty());
    }

    #[tokio::test]
    async fn removing_one_browser_ends_its_view_and_leaves_the_other() {
        let door = enabled();
        let pair = || {
            door.begin().unwrap();
            let room = &door.rooms(false)[0];
            let (access, end) = door.proof(room).unwrap().accept().unwrap();
            let login = Login {
                remember: true,
                browser: "Chrome".into(),
                os: "Android".into(),
                ..Default::default()
            };
            let id = access.identity(&login, &[1; 16]).unwrap();
            let saved = access.finish().unwrap();
            assert_eq!(door.connected().as_deref(), Some("Chrome on Android"));
            (id, saved, end)
        };
        let (first, first_key, mut left) = pair();
        door.disconnect();
        left.changed().await.unwrap();
        assert_eq!(*left.borrow(), Some("disconnected"));
        assert_eq!(door.saved().len(), 1);
        let (second, second_key, mut end) = pair();
        assert_ne!(first_key["credential"], second_key["credential"]);
        assert_eq!(door.saved().len(), 2);
        let pending = door.proof(second_key["pass"].as_str().unwrap()).unwrap();
        assert!(door.remove(Some(first)));
        assert!(end.borrow().is_none());
        assert!(pending.accept().is_none());
        assert!(door.proof(first_key["pass"].as_str().unwrap()).is_err());
        assert_eq!(door.rooms(true), [token_hex(&second)]);
        let returning = door.proof(&token_hex(&second)).unwrap();
        assert_eq!(returning.secret, second_key["credential"]);
        assert!(door.remove(None));
        end.changed().await.unwrap();
        assert_eq!(*end.borrow(), Some("pairing_changed"));
        assert!(returning.accept().is_none());
        assert!(door.connected().is_none());
        assert!(door.saved().is_empty());
    }

    #[test]
    fn writing_the_list_leaves_the_card_free_and_serializes_writers() {
        let door = enabled();
        let state = Arc::downgrade(&door.state);
        let writer = Arc::downgrade(&door.writer);
        let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls = writes.clone();
        door.state.lock().book.before_write = Some(Arc::new(move || {
            assert!(state.upgrade().unwrap().try_lock().is_some());
            assert!(writer.upgrade().unwrap().try_lock().is_none());
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }));
        door.begin().unwrap();
        let (access, _end) = door.proof(&door.rooms(false)[0]).unwrap().accept().unwrap();
        let login = Login {
            remember: true,
            ..Default::default()
        };
        let id = access.identity(&login, &[1; 16]).unwrap();
        access.finish().unwrap();
        assert!(door.remove(Some(id)));
        assert_eq!(writes.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert!(door.saved().is_empty());
    }

    #[test]
    fn a_reset_while_saving_starts_with_an_empty_list() {
        let door = enabled();
        let state = Arc::downgrade(&door.state);
        let writer = Arc::downgrade(&door.writer);
        door.state.lock().book.before_write = Some(Arc::new(move || {
            let door = Door {
                state: state.upgrade().unwrap(),
                writer: writer.upgrade().unwrap(),
            };
            door.pairing([2; 16], true);
        }));
        door.begin().unwrap();
        let (access, _end) = door.proof(&door.rooms(false)[0]).unwrap().accept().unwrap();
        let login = Login {
            remember: true,
            ..Default::default()
        };
        access.identity(&login, &[1; 16]).unwrap();
        assert!(!access.ready(&mut serde_json::json!({})));
        assert!(door.saved().is_empty());
    }

    #[test]
    fn removal_takes_effect_even_when_the_file_is_busy() {
        let door = enabled();
        door.begin().unwrap();
        let room = &door.rooms(false)[0];
        let (access, end) = door.proof(room).unwrap().accept().unwrap();
        let login = Login {
            remember: true,
            ..Default::default()
        };
        let id = access.identity(&login, &[1; 16]).unwrap();
        access.finish().unwrap();
        door.state.lock().book.fail_writes();
        assert!(!door.remove(Some(id)));
        assert_eq!(door.saved().len(), 1);
        assert_eq!(*end.borrow(), Some("pairing_changed"));
        assert!(door.rooms(true).is_empty());
        assert!(door.proof(&token_hex(&id)).is_err());
    }
}
