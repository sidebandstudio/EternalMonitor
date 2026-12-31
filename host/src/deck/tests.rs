use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use eternal_wire::v2::talk::TalkEnd;
use serde_json::{json, Value};

use super::source::Source;
use super::work::LOOK;
use super::*;

/// A lamp that goes on and off, and one more button for every page.
#[derive(Default)]
struct Room {
    on: AtomicBool,
    /// Those that were begun.
    presses: AtomicU32,
    locked: AtomicBool,
    /// Whoever holds it holds up the lamp.
    busy: Mutex<()>,
    /// How long the list of offers is.
    more: AtomicU32,
    /// It may get longer.
    searching: AtomicBool,
}

struct Lamp(Arc<Room>);

fn lamp() -> Do {
    Do::new("lamp", "switch", Value::Null)
}

impl Source for Lamp {
    fn offers(&mut self) -> Vec<Group> {
        let more = (0..self.0.more.load(Ordering::SeqCst)).map(|n| Offer {
            what: Do::new("lamp", "switch", json!(n)),
            face: Face::new("program", Words::Name(format!("A lamp with a name {n}"))),
        });
        let first = Offer {
            what: lamp(),
            face: self.face(&lamp()),
        };
        vec![Group {
            id: "lamps",
            name: say("Sound"),
            offers: std::iter::once(first).chain(more).collect(),
            searching: self.0.searching.load(Ordering::SeqCst),
            note: None,
        }]
    }
    fn first(&mut self) -> Vec<Do> {
        vec![lamp()]
    }
    fn face(&mut self, what: &Do) -> Face {
        let title = what.with.as_str();
        let title = title.map_or_else(|| say("Volume"), |title| Words::Name(title.into()));
        let on = self.0.on.load(Ordering::SeqCst);
        let presses = self.0.presses.load(Ordering::SeqCst).to_string();
        Face {
            picture: Some(Picture::new(vec![7; 3_000])),
            now: Now::new(
                if on { Look::On } else { Look::Plain },
                say_with("{percent}%", &[("percent", &presses)]),
            ),
            ..Face::new("star", title)
        }
    }
    fn press(&mut self, _: &Do, _: &Press) -> Result<(), Words> {
        self.0.presses.fetch_add(1, Ordering::SeqCst);
        drop(self.0.busy.lock());
        self.0.on.fetch_xor(true, Ordering::SeqCst);
        Ok(())
    }
}

/// Another source, which has nothing to do with the lamp.
struct Bell;

impl Source for Bell {
    fn offers(&mut self) -> Vec<Group> {
        Vec::new()
    }
    fn first(&mut self) -> Vec<Do> {
        vec![Do::new("bell", "ring", Value::Null)]
    }
    fn face(&mut self, _: &Do) -> Face {
        Face::new("star", say("Music"))
    }
    fn press(&mut self, _: &Do, _: &Press) -> Result<(), Words> {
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
    /// Its owner lets it control the computer.
    controls: bool,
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
            controls: true,
        }
    }

    fn say(&mut self, message: Value) {
        self.end.say(message.to_string().as_bytes(), Instant::now());
    }

    fn exchange(&mut self) {
        let now = Instant::now();
        while let Some(talk) = self.end.next(now) {
            let late = self.late;
            let controls = self.controls;
            self.deck
                .hear(self.session, talk, now, controls, |_| Some(late));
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
    #[track_caller]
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
        Computer::new(move || {
            if door.locked.load(Ordering::SeqCst) {
                Ready::Locked
            } else {
                Ready::Yes
            }
        })
        .with("lamp", move || Lamp(lamp))
        .with("bell", || Bell)
    });
    (Arc::new(deck), room)
}

fn hello(lang: &str) -> Value {
    json!({"hello": {"v": 1, "lang": lang}})
}

#[track_caller]
fn until(mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(20), "never");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Says hello and returns the lamp's button. The bell's is the next.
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
    deck.due([2]);
    let mut second = Device::new(&deck, 2);
    assert_eq!(greeted(&mut second), button);
    assert_eq!(room.presses.load(Ordering::SeqCst), 0);
    assert!(deck.next(1, Instant::now()).is_none());
}

/// The device takes a new session for it, and the old one can end before the
/// message is there.
#[test]
fn the_buttons_fill_the_device_and_leave_it_from_here() {
    let (deck, _) = deck();
    assert_eq!(deck.fills_the_device(), None);
    let mut hello = hello("en");
    hello["hello"]["full"] = json!(false);
    let mut device = Device::new(&deck, 1);
    device.say(hello.clone());
    device.until(|said| said.get("pages").is_some());
    assert_eq!(deck.fills_the_device(), Some(false));
    // Nothing to say, and nothing is kept for later.
    deck.fill_the_device(false);

    deck.fill_the_device(true);
    let show = device.until(|said| said.get("show").is_some());
    assert_eq!(show, json!({"show": {"full": true}}));
    assert_eq!(deck.fills_the_device(), Some(true));

    // Back before the first switch is done: the message is lost with the old
    // session, and the new one hears it.
    deck.fill_the_device(false);
    deck.due([2]);
    hello["hello"]["full"] = json!(true);
    let mut device = Device::new(&deck, 2);
    device.say(hello.clone());
    let show = device.until(|said| said.get("show").is_some());
    assert_eq!(show, json!({"show": {"full": false}}));

    // It is done. What the device does next by itself stands.
    for (session, full) in [(3, false), (4, true)] {
        deck.due([session]);
        hello["hello"]["full"] = json!(full);
        let mut device = Device::new(&deck, session);
        device.say(hello.clone());
        device.until(|said| said.get("pages").is_some());
        device.exchange();
        assert!(device.heard.iter().all(|said| said.get("show").is_none()));
        assert_eq!(deck.fills_the_device(), Some(full));
    }
}

#[test]
fn an_older_app_is_never_told_to_show_only_buttons() {
    let (deck, _) = deck();
    let mut device = Device::new(&deck, 1);
    greeted(&mut device);
    assert_eq!(deck.fills_the_device(), None);
    deck.fill_the_device(true);
    device.exchange();
    assert!(device.heard.iter().all(|said| said.get("show").is_none()));
    assert_eq!(deck.fills_the_device(), None);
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
    until(|| {
        device.exchange();
        !device.pictures.is_empty()
    });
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
    assert_eq!(view.pages[0].buttons.len(), 3);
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
    assert_eq!(deck.view().pages[0].buttons.len(), 2);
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

#[test]
fn a_slow_source_holds_up_only_its_own_buttons() {
    let (deck, room) = deck();
    let mut device = Device::new(&deck, 1);
    let lamp = greeted(&mut device);
    let bell = u64::from(deck.view().pages[0].buttons[1].id);
    let busy = room.busy.lock();
    device.say(json!({"press": {"n": 1, "button": lamp, "at": 1}}));
    device.say(json!({"press": {"n": 2, "button": bell, "at": 1}}));
    assert_eq!(device.done(2)["ok"], true);
    assert!(!device.heard.iter().any(|said| said["done"]["n"] == 1));
    // After a while its button says so, and the others go on.
    let state = device.until(|said| said["state"]["of"][lamp.to_string()]["look"] == "gone");
    assert_eq!(state["state"]["of"][lamp.to_string()]["says"], "No answer");
    device.say(json!({"press": {"n": 3, "button": bell, "at": 1}}));
    assert_eq!(device.done(3)["ok"], true);
    drop(busy);
    assert_eq!(device.done(1)["ok"], true);
    device.until(|said| said["state"]["of"][lamp.to_string()]["look"] == "on");
}

/// Whoever pressed has given up by then, or is gone.
#[test]
fn a_press_that_waited_too_long_or_lost_its_connection_does_not_happen() {
    let (deck, room) = deck();
    let mut device = Device::new(&deck, 1);
    let lamp = greeted(&mut device);
    let press = |n: u32| json!({"press": {"n": n, "button": lamp, "at": 1}});
    let begun = || room.presses.load(Ordering::SeqCst);

    let busy = room.busy.lock();
    device.say(press(1));
    until(|| {
        device.exchange();
        begun() == 1
    });
    // On its way for so long already that it is in time only for now.
    device.late = Duration::from_millis(1_700);
    device.say(press(2));
    device.exchange();
    device.late = Duration::ZERO;
    std::thread::sleep(Duration::from_millis(400));
    drop(busy);
    assert_eq!(device.done(1)["ok"], true);
    let late = device.done(2);
    assert_eq!(late["says"], "That came too late, so nothing happened.");
    assert_eq!(begun(), 1);

    let busy = room.busy.lock();
    device.say(press(3));
    until(|| {
        device.exchange();
        begun() == 2
    });
    device.say(press(4));
    device.exchange();
    deck.due(None);
    drop(busy);
    let mut next = Device::new(&deck, 2);
    greeted(&mut next);
    next.say(press(1));
    assert_eq!(next.done(1)["ok"], true);
    assert_eq!(begun(), 3, "the fourth went with its connection");
}

#[test]
fn a_phone_beside_a_tablet_has_a_talk_of_its_own() {
    let (deck, _) = deck();
    let (mut tablet, mut phone) = (Device::new(&deck, 1), Device::new(&deck, 2));
    let lamp = greeted(&mut tablet);
    phone.say(hello("de"));
    phone.until(|said| said.get("state").is_some());
    phone.say(json!({"press": {"n": 7, "button": lamp, "at": 1}}));
    assert_eq!(phone.done(7)["ok"], true);
    tablet.until(|said| said["state"]["of"][lamp.to_string()]["look"] == "on");
    assert!(!tablet.heard.iter().any(|said| said.get("done").is_some()));
    // The tablet's connection ends; the phone's goes on.
    deck.due([2]);
    assert!(deck.next(1, Instant::now()).is_none());
    phone.say(json!({"press": {"n": 8, "button": lamp, "at": 1}}));
    assert_eq!(phone.done(8)["ok"], true);
}

/// What is due can always be sent, whichever sessions there were.
#[test]
fn nothing_is_due_for_a_session_that_is_over() {
    let (deck, _) = deck();
    let mut device = Device::new(&deck, 1);
    greeted(&mut device);
    // Said, and never heard.
    deck.change(Change::AddPage).unwrap();
    let long = Instant::now() + Duration::from_secs(60);
    until(|| deck.due([1]).is_some_and(|due| due < long));
    assert_eq!(deck.due([2]), None);
    assert_eq!(deck.due([1]), None);
    assert!(deck.next(1, long).is_none());
}

#[test]
fn a_picture_goes_out_once_however_often_it_is_asked_for() {
    let (deck, _) = deck();
    let mut device = Device::new(&deck, 1);
    device.say(hello("en"));
    let pages = device.until(|said| said.get("pages").is_some());
    let id = pages["pages"]["pages"][0]["buttons"][0]["picture"].clone();
    device.say(json!({"want": {"pictures": vec![id.clone(); 5_000]}}));
    device.say(json!({"want": {"pictures": [id]}}));
    device.say(json!({"change": {"n": 1, "do": "add_page"}}));
    assert_eq!(device.done(1)["ok"], true);
    assert_eq!(device.pictures.len(), 1);
}

/// One message too long would make the device deaf for the whole session.
#[test]
fn a_list_too_long_for_a_message_is_shortened_and_says_so() {
    let (deck, room) = deck();
    room.more.store(5_000, Ordering::SeqCst);
    let mut device = Device::new(&deck, 1);
    let button = greeted(&mut device);
    device.say(json!({"find": {"n": 1}}));
    let offers = device.until(|said| said["offers"]["n"] == 1);
    let group = &offers["offers"]["groups"][0];
    let count = group["offers"].as_array().unwrap().len();
    assert!((1_000..5_000).contains(&count), "{count}");
    assert!(group["note"].as_str().unwrap().contains("more"));
    device.say(json!({"press": {"n": 2, "button": button, "at": 1}}));
    assert_eq!(device.done(2)["ok"], true);
}

/// With thousands of programs a list takes longer than a frame.
#[test]
fn a_list_is_put_together_only_when_it_changed() {
    let (deck, room) = deck();
    room.searching.store(true, Ordering::SeqCst);
    let mut device = Device::new(&deck, 1);
    greeted(&mut device);
    device.say(json!({"find": {"n": 1}}));
    let count = |offers: &Value| {
        let offers = &offers["offers"]["groups"][0]["offers"];
        offers.as_array().unwrap().len()
    };
    let offers = device.until(|said| said["offers"]["n"] == 1);
    assert_eq!(count(&offers), 1);
    let looked = |deck: &Deck| deck.state.lock().helper("lamp").unwrap().offered;
    for _ in 0..3 {
        let before = looked(&deck);
        until(|| looked(&deck) != before);
        assert!(deck.state.lock().tell().is_empty());
    }
    assert!(deck.state.lock().talks[&1].finds());

    room.more.store(1, Ordering::SeqCst);
    let offers = device.until(|said| said["offers"]["n"] == 1);
    assert_eq!(count(&offers), 2);
    room.searching.store(false, Ordering::SeqCst);
    let offers = device.until(|said| said["offers"]["n"] == 1);
    assert_eq!(offers["offers"]["groups"][0]["searching"], false);
    until(|| !deck.state.lock().talks[&1].finds());
}

#[test]
fn a_long_title_is_cut_for_the_device() {
    let (deck, _) = deck();
    let mut device = Device::new(&deck, 1);
    greeted(&mut device);
    let page = deck.view().pages[0].id;
    let what = Do::new("lamp", "switch", json!("x".repeat(100_000)));
    deck.change(Change::Add { page, at: 0, what }).unwrap();
    let pages = device.until(|said| said["pages"].to_string().contains("xxx"));
    assert!(pages.to_string().len() < 5_000);
}

fn folder(name: &str) -> std::path::PathBuf {
    let folder = std::env::temp_dir().join(format!("em-deck-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// The picture is sent from the thread that asks what is due.
#[cfg(unix)]
#[test]
fn a_slow_disk_holds_up_nobody() {
    let folder = folder("slow");
    let (deck, _) = deck();
    deck.open(&folder);
    let mut device = Device::new(&deck, 1);
    let button = greeted(&mut device);
    // A file that takes as long as it takes until someone reads it.
    let pipe = folder.join("deck.json.tmp");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let (tell, told) = mpsc::channel();
    let writing = Arc::clone(&deck);
    std::thread::spawn(move || {
        writing.change(Change::AddPage).unwrap();
        // The deck's thread is at the file by now, or soon will be.
        std::thread::sleep(LOOK);
        for _ in 0..50 {
            writing.due([1]);
            writing.view();
        }
        tell.send(()).unwrap();
    });
    // The press would wait for ever where this fails.
    assert!(told.recv_timeout(Duration::from_secs(10)).is_ok());
    device.say(json!({"press": {"n": 1, "button": button, "at": 1}}));
    assert_eq!(device.done(1)["ok"], true);
    let read = std::fs::read_to_string(&pipe).unwrap();
    assert!(read.contains("pages"));
    until(|| folder.join("deck.json").exists());
    drop((device, deck));
    std::fs::remove_dir_all(folder).unwrap();
}

/// Pages as the first 0.4 Beta saved them: all of it is shown, and saved again
/// as it was.
#[test]
fn every_button_of_an_earlier_version_keeps_its_place_name_and_picture() {
    let read = |file: &Path| -> Option<Value> {
        let text = std::fs::read(file).ok()?;
        Some(serde_json::from_slice::<Value>(&text).ok()?["pages"].take())
    };
    let old = "tests/fixtures/old/0.4.0-beta.235/changed/deck.json";
    let old = Path::new(env!("CARGO_MANIFEST_DIR")).join(old);
    let before = read(&old).unwrap();
    let folder = folder("earlier");
    let mine = folder.join("deck.json");
    std::fs::copy(&old, &mine).unwrap();
    let deck = Arc::new(Deck::sample());
    deck.open(&folder);
    until(|| !deck.view().starting);

    let pages = deck.view().pages;
    let shown: Vec<&ButtonView> = pages.iter().flat_map(|page| &page.buttons).collect();
    let saved = before.as_array().unwrap().iter();
    let saved: Vec<&Value> = saved
        .flat_map(|page| page["buttons"].as_array().unwrap())
        .collect();
    assert_eq!((shown.len(), saved.len()), (40, 40));
    for (shown, saved) in shown.iter().zip(saved) {
        assert_eq!(json!(shown.id), saved["id"]);
        assert_eq!(json!(shown.what), saved["do"]);
        assert_eq!(shown.renamed, saved.get("name").is_some(), "{saved}");
        if let Some(name) = saved.get("name") {
            assert_eq!(json!(shown.name.shown()), *name);
        }
        if let Some(picture) = saved.get("picture") {
            assert_eq!(json!(shown.symbol), *picture);
        }
    }

    // A name is changed and taken back: all of it is saved again.
    std::fs::remove_file(&mine).unwrap();
    let (button, name) = (shown[0].id, Some("Another".to_string()));
    deck.change(Change::Name { button, name }).unwrap();
    until(|| read(&mine).is_some_and(|now| now != before));
    deck.change(Change::Undo).unwrap();
    until(|| read(&mine).as_ref() == Some(&before));
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_change_that_cannot_be_saved_says_so() {
    let folder = folder("unsaved");
    // The file is of a later version, so it stays as it is.
    std::fs::write(folder.join("deck.json"), r#"{"version": 9}"#).unwrap();
    let (deck, _) = deck();
    deck.open(&folder);
    let mut device = Device::new(&deck, 1);
    greeted(&mut device);
    assert!(!deck.view().unsaved, "nothing was changed yet");
    device.say(json!({"change": {"n": 1, "do": "add_page"}}));
    assert_eq!(device.done(1)["ok"], true);
    let said = device.until(|said| said.get("unsaved").is_some());
    assert_eq!(said["unsaved"]["says"], not_saved().spoken(Lang::En));
    assert!(deck.view().unsaved);
    std::fs::remove_dir_all(folder).unwrap();
}

/// What an agent changed goes back as a whole, and nothing someone else has
/// done since goes with it.
#[test]
fn a_change_goes_back_beside_what_others_did_since() {
    let (deck, _room) = deck();
    until(|| !deck.view().starting);
    let page = deck.view().pages[0].id;
    let lamps = |count| vec![lamp(); count];
    let ids = |page: usize| -> Vec<u32> {
        let view = deck.view();
        view.pages[page]
            .buttons
            .iter()
            .map(|button| button.id)
            .collect()
    };
    let first = ids(0);

    // More than one page can hold: two new pages, which go again.
    let what = lamps(14);
    let added = deck
        .change_for_an_agent(Change::AddPageWith { what })
        .unwrap();
    assert_eq!((added.buttons.len(), added.pages.len()), (14, 2));
    assert!(deck.take_touched().is_empty(), "nobody else did it");
    let (kept, second) = (ids(1)[0], deck.view().pages[1].id);
    deck.change(Change::Move {
        button: kept,
        page,
        at: 0,
    })
    .unwrap();
    assert_eq!(deck.take_touched(), [kept]);
    deck.take_back(&added).unwrap();
    assert_eq!(deck.view().pages.len(), 1);
    assert_eq!(ids(0), [vec![kept], first.clone()].concat());
    assert_eq!(deck.take_back(&added), Err(Refused::NothingToUndo));
    assert!(deck.view().pages.iter().all(|page| page.id != second));

    // Side by side where they were sent, also from before that place.
    let what = lamps(3);
    let add = |what: &Do| Change::Add {
        page,
        at: 99,
        what: what.clone(),
    };
    let add = Change::Several(what.iter().map(add).collect());
    deck.change_for_an_agent(add).unwrap();
    let before = ids(0);
    let buttons = vec![before[0], before[3]];
    let gather = Change::Gather {
        buttons: buttons.clone(),
        page,
        at: 1,
    };
    let moved = deck.change_for_an_agent(gather).unwrap();
    assert_eq!(ids(0)[1..3], buttons);
    deck.take_back(&moved).unwrap();
    assert_eq!(ids(0), before);

    // No room for it any more: nothing of it goes back.
    let gone = Change::Several(
        before
            .iter()
            .map(|id| Change::Remove { button: *id })
            .collect(),
    );
    let gone = deck.change_for_an_agent(gone).unwrap();
    for _ in 0..12 {
        deck.change(Change::Add {
            page,
            at: 0,
            what: lamp(),
        })
        .unwrap();
    }
    let full = ids(0);
    assert_eq!(deck.can_take_back(&gone), Some(Err(Refused::PageFull)));
    assert_eq!(deck.take_back(&gone), Err(Refused::PageFull));
    assert_eq!(ids(0), full);

    // All of it or nothing.
    let several = vec![
        Change::Remove { button: full[0] },
        Change::Remove { button: 9_999 },
    ];
    let refused = deck.change_for_an_agent(Change::Several(several));
    assert_eq!(refused, Err(Refused::Gone));
    assert_eq!(ids(0), full);
}

/// Its old number can be another button's by then, and a press on its way.
#[test]
fn a_button_that_comes_back_has_a_new_number() {
    let (deck, _room) = deck();
    until(|| !deck.view().starting);
    let there = |deck: &Arc<Deck>| {
        let buttons = deck.view().pages[0].buttons.clone().into_iter();
        let buttons = buttons.map(|button| (button.id, button.name));
        buttons.collect::<Vec<_>>()
    };
    let before = there(&deck);
    let (id, name) = before[0].clone();
    let removed = deck.change_for_an_agent(Change::Remove { button: id });
    let removed = removed.unwrap();
    let numbers = deck.take_back(&removed).unwrap();
    let new = there(&deck)[0].0;
    assert_eq!(numbers, [(id, new)]);
    assert!(before.iter().all(|(old, _)| *old != new));
    assert_eq!(there(&deck)[0].1, name, "at its place, and known at once");
    assert_eq!(there(&deck)[1..], before[1..]);
}

/// Nobody looks at the buttons, and still an agent hears how things are now.
#[test]
fn the_computer_is_looked_at_for_an_agent() {
    let (deck, room) = deck();
    let ready = |deck: &Arc<Deck>| {
        let asked = Instant::now();
        until(|| deck.ready_for_an_agent(asked));
        let groups = deck.view().groups;
        groups.iter().map(|group| group.offers.len()).sum::<usize>()
    };
    assert_eq!(ready(&deck), 1);
    room.more.store(3, Ordering::SeqCst);
    assert_eq!(ready(&deck), 4);
}

// ── The Pencil's menu ───────────────────────────────────────────────────────

/// What was pressed on the keyboard, in order.
type Pressed = Arc<Mutex<Vec<String>>>;

struct Keys(Pressed);

impl keys::Keyboard for Keys {
    fn press(&mut self, keys: &keys::Keys) -> bool {
        self.0.lock().push(keys.name().spoken(Lang::En));
        true
    }
}

fn drawing_deck() -> (Arc<Deck>, Pressed) {
    let pressed = Pressed::default();
    let inside = Arc::clone(&pressed);
    let deck = Deck::with(move || {
        let (own, common) = (Arc::clone(&inside), Arc::clone(&inside));
        Computer::new(Ready::default)
            .with("keys", move || keys::Shortcuts(Keys(common)))
            .with(pencil::BY, move || pencil::Pencil(Keys(own)))
    });
    (Arc::new(deck), pressed)
}

/// Says hello as a device with a Pencil does, and returns its menu.
fn menu(device: &mut Device) -> Vec<Value> {
    device.say(json!({"hello": {"v": 1, "lang": "en", "full": false, "pencil": true}}));
    let said = device.until(|said| said.get("pages").is_some());
    places(&said)
}

fn places(said: &Value) -> Vec<Value> {
    said["pages"]["pencil"]["places"]
        .as_array()
        .unwrap()
        .clone()
}

fn named(places: &[Value], name: &str) -> Value {
    let place = places.iter().find(|place| place["name"] == name);
    place.unwrap_or_else(|| panic!("no {name}"))["id"].clone()
}

#[test]
fn a_choice_in_the_pencils_menu_presses_its_keys_once() {
    let (deck, pressed) = drawing_deck();
    let mut device = Device::new(&deck, 1);
    let places = menu(&mut device);
    let said: Vec<_> = places
        .iter()
        .map(|place| (place["name"].as_str(), place["symbol"].as_str()))
        .collect();
    let wanted = [
        ("Brush", "brush"),
        ("Redo", "redo"),
        ("Bigger brush", "bigger"),
        ("Eraser", "eraser"),
        ("Smaller brush", "smaller"),
        ("Undo", "undo"),
    ];
    assert_eq!(
        said,
        wanted.map(|(name, symbol)| (Some(name), Some(symbol)))
    );
    for (n, (name, _)) in wanted.iter().enumerate() {
        let id = named(&places, name);
        device.say(json!({"press": {"n": n, "button": id, "at": 0}}));
        assert_eq!(device.done(n as u32)["ok"], true, "{name}");
    }
    let expected = if cfg!(target_os = "macos") {
        ["B", "⇧ + ⌘ + Z", "]", "E", "[", "⌘ + Z"]
    } else {
        ["B", "Ctrl + Shift + Z", "]", "E", "[", "Ctrl + Z"]
    };
    assert_eq!(*pressed.lock(), expected);
}

#[test]
fn only_a_device_that_controls_the_computer_has_its_pencils_menu() {
    let (deck, pressed) = drawing_deck();
    let mut device = Device::new(&deck, 1);
    device.controls = false;
    let place = menu(&mut device)[0]["id"].clone();
    device.say(json!({"press": {"n": 1, "button": place, "at": 0}}));
    let no = device.done(1);
    assert_eq!(no["ok"], false);
    assert_eq!(no["says"], "This device doesn't control this computer now.");
    for (n, wish) in [
        json!("reset"),
        json!({"remove": {"place": place}}),
        json!({"set": {"place": place, "keys": {"key": "f5"}}}),
    ]
    .into_iter()
    .enumerate()
    {
        let n = n as u32 + 2;
        device.say(json!({"change": {"n": n, "do": {"pencil": wish}}}));
        assert_eq!(device.done(n)["ok"], false);
    }
    device.say(json!({"draw": {"n": 8, "what": "brush", "at": 0}}));
    assert_eq!(device.done(8)["ok"], false);
    // Its owner lets it again.
    device.controls = true;
    device.say(json!({"press": {"n": 9, "button": place, "at": 0}}));
    assert_eq!(device.done(9)["ok"], true);
    assert_eq!(*pressed.lock(), ["B"]);
}

/// A gesture can do one action without the menu, whatever is in that. It is
/// one of the drawing actions and nothing else.
#[test]
fn an_action_is_done_by_its_name_once() {
    let (deck, pressed) = drawing_deck();
    let mut device = Device::new(&deck, 1);
    let places = menu(&mut device);
    let eraser = named(&places, "Eraser");
    device.say(json!({"change": {"n": 1, "do": {"pencil": {"remove": {"place": eraser}}}}}));
    assert_eq!(device.done(1)["ok"], true);
    device.say(json!({"draw": {"n": 2, "what": "eraser", "at": 0}}));
    assert_eq!(device.done(2)["ok"], true);
    for (n, what) in [(3, "key"), (4, "copy"), (5, "")] {
        device.say(json!({"draw": {"n": n, "what": what, "at": 0}}));
        assert_eq!(device.done(n)["says"], unknown().spoken(Lang::En));
    }
    assert_eq!(*pressed.lock(), ["E"]);
}

#[test]
fn an_older_app_hears_nothing_of_the_pencils_menu() {
    let (deck, _) = drawing_deck();
    let mut older = Device::new(&deck, 1);
    older.say(hello("en"));
    let said = older.until(|said| said.get("pages").is_some());
    assert_eq!(said["pages"].get("pencil"), None);
    older.say(json!({"find": {"n": 1}}));
    let offers = older.until(|said| said.get("offers").is_some())["offers"].take();
    let groups = offers["groups"].as_array().unwrap();
    assert!(!groups.is_empty());
    assert!(groups.iter().all(|group| group["id"] != "drawing"));
    // Nor does the window, or an agent, which reads what the window shows.
    let view = deck.view();
    assert!(view.groups.iter().all(|group| group.id != "drawing"));
    let shown = view.pages.iter().flat_map(|page| &page.buttons);
    assert!(shown
        .map(|button| &button.what.by)
        .all(|by| by != pencil::BY));
}

#[test]
fn the_pencils_menu_is_changed_where_it_is_used() {
    let (deck, pressed) = drawing_deck();
    let mut device = Device::new(&deck, 1);
    let mut now = menu(&mut device);
    device.say(json!({"find": {"n": 1, "pencil": true}}));
    let offers = device.until(|said| said.get("offers").is_some())["offers"].take();
    let groups = offers["groups"].as_array().unwrap();
    // Its own come first.
    assert_eq!(groups[0]["id"], "drawing");
    let click = named(groups[0]["offers"].as_array().unwrap(), "Right-click");
    assert!(groups.iter().any(|group| group["id"] == "shortcuts"));

    let mut n = 1;
    let mut change = |device: &mut Device, wish: Value| {
        n += 1;
        device.say(json!({"change": {"n": n, "do": {"pencil": wish}}}));
        let done = device.done(n);
        assert_eq!(done["ok"], true, "{done}");
        places(&device.until(|said| said.get("pages").is_some()))
    };
    let brush = named(&now, "Brush");
    now = change(
        &mut device,
        json!({"set": {"place": brush, "keys": {"key": "p"}}}),
    );
    assert_eq!(now[0]["name"], "P");
    now = change(&mut device, json!({"add": {"at": 6, "offer": click}}));
    assert_eq!(now[6]["name"], "Right-click");
    let last = now[6]["id"].clone();
    now = change(&mut device, json!({"move": {"place": last, "at": 0}}));
    assert_eq!(
        (&now[0]["name"], &now[1]["name"]),
        (&json!("Right-click"), &json!("P"))
    );
    let undo = named(&now, "Undo");
    now = change(&mut device, json!({"remove": {"place": undo}}));
    assert_eq!(now.len(), 6);

    // The brush is gone: a press still on its way finds nothing.
    device.say(json!({"press": {"n": 90, "button": brush, "at": 0}}));
    assert_eq!(device.done(90)["ok"], false);
    device.say(json!({"press": {"n": 91, "button": now[1]["id"], "at": 0}}));
    assert_eq!(device.done(91)["ok"], true);
    assert_eq!(*pressed.lock(), ["P"]);
    assert!(!deck.view().can_undo, "the pages did not change");
    now = change(&mut device, json!("reset"));
    assert_eq!(now[0]["name"], "Brush");
}

/// Whoever wrote it into the file or asks for it in a message.
#[test]
fn a_page_never_types_a_letter() {
    let folder = folder("letters");
    let place = |id: u32, what: &str, with: Value| json!({"id": id, "do": {"by": "pencil", "what": what, "with": with}});
    let saved = json!({"version": 1, "next": 9, "pages": [{"id": 1, "buttons": [
        place(2, "brush", Value::Null), place(3, "key", json!({"key": "A"})),
    ]}]});
    std::fs::write(folder.join("deck.json"), saved.to_string()).unwrap();
    let (deck, pressed) = drawing_deck();
    deck.open(&folder);
    let mut device = Device::new(&deck, 1);
    menu(&mut device);
    for button in [2, 3] {
        device.say(json!({"press": {"n": button, "button": button, "at": 0}}));
        assert_eq!(device.done(button)["says"], unknown().spoken(Lang::En));
        deck.press(button, Part::Middle);
    }
    device.say(
        json!({"change": {"n": 7, "do": {"add": {"page": 1, "at": 0, "keys": {"key": "a"}}}}}),
    );
    assert_eq!(device.done(7)["ok"], false);
    let offer = Do::new(pencil::BY, "brush", Value::Null).id();
    device.say(json!({"change": {"n": 8, "do": {"add": {"page": 1, "at": 0, "offer": offer}}}}));
    assert_eq!(device.done(8)["ok"], false);
    assert!(pressed.lock().is_empty());
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_right_click_goes_to_whoever_sends_the_input_and_waits_for_its_word() {
    let (deck, _) = drawing_deck();
    let mut device = Device::new(&deck, 1);
    menu(&mut device);
    let offer = Do::new(pencil::BY, "right_click", Value::Null).id();
    device.say(json!({"find": {"n": 1, "pencil": true}}));
    device.until(|said| said.get("offers").is_some());
    device.say(json!({"change": {"n": 2, "do": {"pencil": {"add": {"at": 0, "offer": offer}}}}}));
    let pages = device.until(|said| said.get("pages").is_some());
    let place = places(&pages)[0]["id"].clone();
    // Without a place there is nothing to click.
    device.say(json!({"press": {"n": 3, "button": place, "at": 0}}));
    assert_eq!(device.done(3)["ok"], false);
    assert!(deck.take_clicks().is_empty());
    for (n, went_out) in [(4, true), (5, false)] {
        device.say(json!({"press": {"n": n, "button": place, "at": 0, "tip": {"x": 7, "y": 65535, "map": 3}}}));
        let mut clicks = Vec::new();
        until(|| {
            device.exchange();
            clicks.extend(deck.take_clicks().into_iter().map(|(_, click)| click));
            !clicks.is_empty()
        });
        let tip = pencil::Tip {
            x: 7,
            y: 65535,
            map: 3,
        };
        assert_eq!(clicks, [pencil::Click { session: 1, n, tip }]);
        assert!(device.heard.iter().all(|said| said["done"]["n"] != n));
        deck.clicked(clicks[0], went_out);
        let answer = device.done(n);
        assert_eq!(answer["ok"], went_out);
        if !went_out {
            assert_eq!(
                answer["says"],
                "The right-click didn't go through. Try again."
            );
        }
    }
}

/// The input thread can answer after the device came back in a new session,
/// whose press may have the same number.
#[test]
fn a_right_click_is_answered_in_its_own_session_only() {
    let (deck, _) = drawing_deck();
    let click = |session| pencil::Click {
        session,
        n: 1,
        tip: pencil::Tip { x: 0, y: 0, map: 0 },
    };
    menu(&mut Device::new(&deck, 1));
    deck.due([2]);
    let mut device = Device::new(&deck, 2);
    menu(&mut device);
    deck.clicked(click(1), false);
    deck.clicked(click(2), true);
    assert_eq!(device.done(1)["ok"], true, "the first it hears is its own");
}

/// Pages as the first 0.4 Beta saved them get the menu beside them, with
/// numbers no button had.
#[test]
fn a_file_of_an_earlier_version_gets_the_first_menu() {
    let old = "tests/fixtures/old/0.4.0-beta.235/changed/deck.json";
    let old = Path::new(env!("CARGO_MANIFEST_DIR")).join(old);
    let folder = folder("first-menu");
    let mine = folder.join("deck.json");
    std::fs::copy(&old, &mine).unwrap();
    let deck = Arc::new(Deck::sample());
    deck.open(&folder);
    let mut device = Device::new(&deck, 1);
    let places = menu(&mut device);
    let view = deck.view();
    let on_pages = |id: &Value| {
        let mut buttons = view.pages.iter().flat_map(|page| &page.buttons);
        buttons.any(|button| json!(button.id) == *id)
    };
    assert_eq!(places.len(), 6);
    assert!(places.iter().all(|place| !on_pages(&place["id"])));
    let before = std::fs::read(&old).unwrap();
    assert_eq!(
        std::fs::read(&mine).unwrap(),
        before,
        "nothing was changed yet"
    );
    device
        .say(json!({"change": {"n": 1, "do": {"pencil": {"remove": {"place": places[0]["id"]}}}}}));
    assert_eq!(device.done(1)["ok"], true);
    let read = |bytes: &[u8]| serde_json::from_slice::<Value>(bytes).ok();
    until(|| {
        let now = std::fs::read(&mine).ok().and_then(|bytes| read(&bytes));
        now.is_some_and(|now| {
            now["pages"] == read(&before).unwrap()["pages"]
                && now["pencil"]["places"].as_array().map(Vec::len) == Some(5)
        })
    });
    std::fs::remove_dir_all(folder).unwrap();
}
