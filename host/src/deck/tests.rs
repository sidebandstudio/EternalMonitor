use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::source::{say_with, Offer};
use super::*;

/// A lamp that goes on and off, and one more button for every page.
#[derive(Default)]
struct Room {
    on: AtomicBool,
    presses: AtomicU32,
    locked: AtomicBool,
}

struct Lamp(Arc<Room>);

fn lamp() -> Do {
    Do::new("lamp", "switch", Value::Null)
}

impl Source for Lamp {
    fn by(&self) -> &'static str {
        "lamp"
    }
    fn offers(&mut self) -> Vec<Group> {
        vec![Group {
            id: "lamps",
            name: say("Sound"),
            offers: vec![Offer {
                what: lamp(),
                face: self.face(&lamp()),
            }],
            searching: false,
            note: None,
        }]
    }
    fn first(&mut self) -> Vec<Do> {
        vec![lamp()]
    }
    fn face(&mut self, _: &Do) -> Face {
        let on = self.0.on.load(Ordering::SeqCst);
        let presses = self.0.presses.load(Ordering::SeqCst).to_string();
        Face {
            picture: Some(Picture::new(vec![7; 3_000])),
            now: Now::new(
                if on { Look::On } else { Look::Plain },
                say_with("{percent}%", &[("percent", &presses)]),
            ),
            ..Face::new("star", say("Volume"))
        }
    }
    fn press(&mut self, _: &Do, _: Part) -> Result<(), Words> {
        self.0.on.fetch_xor(true, Ordering::SeqCst);
        self.0.presses.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// The device's side of the talk.
struct Device {
    deck: Arc<Deck>,
    session: u32,
    end: TalkEnd,
    heard: Vec<Value>,
    pictures: Vec<Vec<u8>>,
    late: Duration,
}

impl Device {
    fn new(deck: &Arc<Deck>, session: u32) -> Self {
        Self {
            deck: Arc::clone(deck),
            session,
            end: TalkEnd::default(),
            heard: Vec::new(),
            pictures: Vec::new(),
            late: Duration::ZERO,
        }
    }

    fn say(&mut self, message: Value) {
        self.end.say(message.to_string().as_bytes(), Instant::now());
    }

    fn exchange(&mut self) {
        let now = Instant::now();
        while let Some(talk) = self.end.next(now) {
            let late = self.late;
            self.deck.hear(self.session, talk, now, |_| Some(late));
        }
        while let Some(talk) = self.deck.next(self.session, now) {
            for message in self.end.hear(talk, now) {
                match message.first() {
                    Some(1) => self.pictures.push(message),
                    _ => self.heard.push(serde_json::from_slice(&message).unwrap()),
                }
            }
        }
    }

    /// Talks until something `wanted` was heard, and returns it.
    fn until(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        let started = Instant::now();
        loop {
            self.exchange();
            if let Some(at) = self.heard.iter().position(&wanted) {
                return self.heard.drain(..=at).next_back().unwrap();
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "only heard {:?}",
                self.heard
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn done(&mut self, n: u32) -> Value {
        self.until(|said| said["done"]["n"] == n)["done"].take()
    }
}

fn deck() -> (Arc<Deck>, Arc<Room>) {
    let room = Arc::new(Room::default());
    let inside = Arc::clone(&room);
    let deck = Deck::with(move || {
        let (lamp, door) = (Arc::clone(&inside), Arc::clone(&inside));
        Computer {
            sources: vec![Box::new(Lamp(lamp))],
            ready: Box::new(move || {
                if door.locked.load(Ordering::SeqCst) {
                    Ready::Locked
                } else {
                    Ready::Yes
                }
            }),
        }
    });
    (Arc::new(deck), room)
}

fn hello(lang: &str) -> Value {
    json!({"hello": {"v": 1, "lang": lang}})
}

/// Says hello and returns the first page's only button.
fn greeted(device: &mut Device) -> u64 {
    device.say(hello("en"));
    let pages = device.until(|said| said.get("pages").is_some());
    device.until(|said| said.get("state").is_some());
    pages["pages"]["pages"][0]["buttons"][0]["id"]
        .as_u64()
        .unwrap()
}

#[test]
fn a_press_happens_once_and_its_result_and_new_state_come_back() {
    let (deck, room) = deck();
    let mut device = Device::new(&deck, 1);
    let button = greeted(&mut device);
    device.say(json!({"press": {"n": 5, "button": button, "at": 1}}));
    assert_eq!(device.done(5), json!({"n": 5, "ok": true}));
    let state = device.until(|said| said.get("state").is_some());
    let now = &state["state"]["of"][button.to_string()];
    assert_eq!(*now, json!({"look": "on", "says": "1%"}));
    assert_eq!(room.presses.load(Ordering::SeqCst), 1);
}

#[test]
fn a_button_changed_on_the_computer_shows_without_a_press() {
    let (deck, room) = deck();
    let mut device = Device::new(&deck, 1);
    greeted(&mut device);
    room.on.store(true, Ordering::SeqCst);
    device.until(|said| said["state"]["of"].to_string().contains("\"on\""));
}

#[test]
fn a_late_press_a_locked_computer_and_a_gone_button_do_nothing() {
    let (deck, room) = deck();
    let mut device = Device::new(&deck, 1);
    let button = greeted(&mut device);
    device.late = Duration::from_secs(3);
    device.say(json!({"press": {"n": 1, "button": button, "at": 1}}));
    assert_eq!(device.done(1)["ok"], false);
    device.late = Duration::ZERO;

    device.say(json!({"press": {"n": 2, "button": 999, "at": 1}}));
    assert_eq!(device.done(2)["says"], "It isn't there any more.");

    room.locked.store(true, Ordering::SeqCst);
    let locked = "Locked. Unlock it to use the buttons.";
    let pc = device.until(|said| said["pc"]["ready"] == false);
    assert_eq!(pc["pc"]["says"], locked);
    device.say(json!({"press": {"n": 3, "button": button, "at": 1}}));
    assert_eq!(device.done(3)["says"], locked);
    assert_eq!(room.presses.load(Ordering::SeqCst), 0);
}

#[test]
fn a_new_session_starts_from_nothing() {
    let (deck, room) = deck();
    let mut first = Device::new(&deck, 1);
    let button = greeted(&mut first);
    // The press never leaves the device before its connection ends.
    first.say(json!({"press": {"n": 1, "button": button, "at": 1}}));
    deck.hang_up();
    let mut second = Device::new(&deck, 2);
    assert_eq!(greeted(&mut second), button);
    assert_eq!(room.presses.load(Ordering::SeqCst), 0);
    assert!(deck.next(1, Instant::now()).is_none());
}

#[test]
fn the_device_hears_its_own_language() {
    let (deck, _) = deck();
    let mut device = Device::new(&deck, 1);
    device.say(hello("de"));
    let pages = device.until(|said| said.get("pages").is_some());
    let name = &pages["pages"]["pages"][0]["buttons"][0]["name"];
    assert_eq!(*name, say("Volume").spoken(Lang::De));
}

#[test]
fn a_picture_is_sent_when_it_is_asked_for() {
    let (deck, _) = deck();
    let mut device = Device::new(&deck, 1);
    device.say(hello("en"));
    let pages = device.until(|said| said.get("pages").is_some());
    let id = pages["pages"]["pages"][0]["buttons"][0]["picture"].clone();
    device.say(json!({"want": {"pictures": [id, "unknown"]}}));
    let started = Instant::now();
    while device.pictures.is_empty() {
        device.exchange();
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(2));
    }
    let bytes = &device.pictures[0];
    assert_eq!(bytes[2..18], *id.as_str().unwrap().as_bytes());
    assert_eq!(bytes[18..], [7; 3_000]);
}

#[test]
fn the_device_and_the_window_change_the_same_pages() {
    let (deck, _) = deck();
    let mut device = Device::new(&deck, 1);
    greeted(&mut device);
    let page = deck.view().pages[0].id;

    device.say(json!({"find": {"n": 1}}));
    let offers = device.until(|said| said["offers"]["n"] == 1);
    let offer = offers["offers"]["groups"][0]["offers"][0]["id"].clone();
    device.say(json!({"change": {"n": 2, "do": {"add": {"page": page, "at": 0, "offer": offer}}}}));
    assert_eq!(device.done(2)["ok"], true);
    device.say(
        json!({"change": {"n": 3, "do": {"add": {"page": page, "at": 0, "web": "file:///"}}}}),
    );
    assert_eq!(device.done(3)["ok"], false);
    let view = deck.view();
    assert_eq!(view.pages[0].buttons.len(), 2);
    assert_eq!(
        view.pages[0].buttons[0].name,
        say("Volume"),
        "it has a face at once"
    );

    let button = view.pages[0].buttons[0].id;
    let name = Some("Desk lamp".to_string());
    deck.change(Change::Name { button, name }).unwrap();
    device.until(|said| said["pages"].to_string().contains("Desk lamp"));

    device.say(json!({"change": {"n": 4, "do": "undo"}}));
    assert_eq!(device.done(4)["ok"], true);
    device.say(json!({"change": {"n": 5, "do": "undo"}}));
    device.say(json!({"change": {"n": 6, "do": "undo"}}));
    assert_eq!(device.done(5)["ok"], true);
    assert_eq!(device.done(6)["says"], "Nothing to undo.");
    assert_eq!(deck.view().pages[0].buttons.len(), 1);
}

#[test]
fn the_computer_is_left_alone_while_nobody_looks() {
    let (deck, room) = deck();
    let mut device = Device::new(&deck, 1);
    greeted(&mut device);
    device.say(json!({"look": {"on": false}}));
    // Its last look may still be under way.
    while device.end.waiting() > 0 {
        device.exchange();
    }
    std::thread::sleep(LOOK * 2);
    device.exchange();
    device.heard.clear();
    room.on.store(true, Ordering::SeqCst);
    std::thread::sleep(LOOK * 2);
    device.exchange();
    assert_eq!(device.heard, Vec::<Value>::new());
    device.say(json!({"look": {"on": true}}));
    device.until(|said| said.get("state").is_some());
}
