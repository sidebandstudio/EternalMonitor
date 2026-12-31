//! Opt-in check for #488, run by `scripts/test-linux-wayland.sh --touch`.
//! A native GTK3 window fills the virtual monitor that the private GNOME
//! portal granted and reports what Mutter delivered to it through the
//! session's EIS touchscreen and keyboard. Fingers and shortcuts go through
//! the same channel calls as an iPad's messages and the Deck's keys.

use super::*;
use crate::input::{norm_to_output_pixel, Sink, Touch};
use eternal_wire::v2::control::{Finger, FingerPhase, Fingers};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;

const SESSION: u32 = 5;
/// Software rendering can hold a single frame for over a second.
const EVENT: Duration = Duration::from_secs(5);
const READY: Duration = Duration::from_secs(30);
/// How long a touch or key that must not come is waited for.
const QUIET: Duration = Duration::from_millis(500);
/// The receiver quits by itself after this, should the test be lost.
const RECEIVER_LIMIT_S: u32 = 150;

/// Only the disposable session the script made: its own home and runtime
/// directory, its own compositor, and no X server to fall back to.
fn guard() {
    assert_eq!(
        std::env::var("ETERNAL_TEST_DESKTOP").as_deref(),
        Ok("gnome-headless")
    );
    assert!(mutter(), "Not a GNOME Wayland session");
    assert!(std::env::var_os("DISPLAY").is_none(), "An X display is set");
    assert_eq!(std::env::var("WAYLAND_DISPLAY").as_deref(), Ok("wayland-0"));
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let runtime = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
    assert!(
        home.starts_with(std::env::temp_dir()) && runtime.starts_with(&home),
        "Not the disposable test home: {home:?}, {runtime:?}"
    );
}

#[derive(Debug)]
struct Contact {
    phase: String,
    id: u64,
    x: f64,
    y: f64,
}

impl Contact {
    fn at(&self, (x, y): (i32, i32)) -> bool {
        (self.x - f64::from(x)).abs() <= 1.5 && (self.y - f64::from(y)).abs() <= 1.5
    }
    fn ended(&self) -> bool {
        self.phase == "end" || self.phase == "cancel"
    }
}

/// The GTK window, and every line it printed so far.
struct Receiver {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<Value>,
    seen: Vec<Value>,
    focused: bool,
}

impl Receiver {
    fn start(monitor: CaptureGeometry) -> Self {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../scripts/linux-touch-receiver.py"
        );
        let mut child = Command::new("python3")
            .arg("-I")
            .arg(script)
            .args([
                monitor.left.to_string(),
                monitor.top.to_string(),
                monitor.width.to_string(),
                monitor.height.to_string(),
                RECEIVER_LIMIT_S.to_string(),
            ])
            .env("GDK_BACKEND", "wayland")
            .env("NO_AT_BRIDGE", "1")
            .env_remove("DISPLAY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("Could not start the GTK receiver");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let value = serde_json::from_str(&line).unwrap_or(Value::String(line));
                if send.send(value).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
            seen: Vec::new(),
            focused: false,
        }
    }

    /// The next line within `within`, or `None` once it passed.
    fn line(&mut self, within: Duration) -> Option<Value> {
        let value = match self.lines.recv_timeout(within) {
            Ok(value) => value,
            Err(mpsc::RecvTimeoutError::Timeout) => return None,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let status = self.child.try_wait();
                panic!("The receiver stopped ({status:?}) after {:?}", self.seen);
            }
        };
        eprintln!("receiver: {value}");
        let kind = value["event"].as_str().unwrap_or_default();
        assert!(
            matches!(kind, "ready" | "touch" | "click" | "key" | "focus" | "bye"),
            "The receiver reported {value}"
        );
        if kind == "focus" {
            self.focused = value["focused"] == true;
        }
        self.seen.push(value.clone());
        Some(value)
    }

    /// The next line of `kind`, past focus changes only.
    fn next(&mut self, kind: &str, what: &str) -> Value {
        self.next_within(kind, what, EVENT)
    }

    fn next_within(&mut self, kind: &str, what: &str, within: Duration) -> Value {
        let until = Instant::now() + within;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let Some(value) = self.line(left) else {
                panic!("No {kind} for {what} within {within:?}");
            };
            match value["event"].as_str() {
                Some(k) if k == kind => return value,
                Some("focus") => {}
                _ => panic!("Expected {kind} for {what}, got {value}"),
            }
        }
    }

    fn touch(&mut self, what: &str) -> Contact {
        let value = self.next("touch", what);
        Contact {
            phase: value["phase"].as_str().unwrap().to_owned(),
            id: value["id"].as_u64().unwrap(),
            x: value["x"].as_f64().unwrap(),
            y: value["y"].as_f64().unwrap(),
        }
    }

    /// Two touches in either order, sorted left to right.
    fn pair(&mut self, phase: &str, what: &str) -> [Contact; 2] {
        let mut pair = [self.touch(what), self.touch(what)];
        pair.sort_by(|a, b| a.x.total_cmp(&b.x));
        for contact in &pair {
            let ok = if phase == "end" {
                contact.ended()
            } else {
                contact.phase == phase
            };
            assert!(ok, "{what}: {contact:?}");
        }
        pair
    }

    /// Neither a touch nor a key arrives for a while.
    fn quiet(&mut self, what: &str) {
        let until = Instant::now() + QUIET;
        while let Some(value) = self.line(until.saturating_duration_since(Instant::now())) {
            assert_eq!(value["event"], "focus", "{what}: unexpected {value}");
        }
    }

    fn wait_for_focus(&mut self) {
        let until = Instant::now() + EVENT;
        while !self.focused {
            let left = until.saturating_duration_since(Instant::now());
            let Some(value) = self.line(left) else {
                panic!("The receiver never got keyboard focus");
            };
            assert_eq!(value["event"], "focus", "Waiting for focus: {value}");
        }
    }

    /// The keys of one chord, in order. A held key's client-side repeat
    /// (if the compositor was slow to release it) is not another press.
    fn chord(&mut self, expected: &[(bool, u64)], what: &str) -> Vec<Value> {
        let mut keys = Vec::new();
        let mut held = Vec::new();
        while keys.len() < expected.len() {
            let key = self.next("key", what);
            let (down, code) = (key["down"] == true, key["code"].as_u64().unwrap());
            if down && held.contains(&code) {
                continue;
            }
            if down {
                held.push(code);
            } else {
                held.retain(|&c| c != code);
            }
            assert_eq!(
                (down, code),
                expected[keys.len()],
                "{what}: keys so far {keys:?}, then {key}"
            );
            keys.push(key);
        }
        keys
    }

    /// The window leaves by itself, with no touch still down for GTK.
    fn finish(mut self) {
        let mut stdin = self.stdin.take().unwrap();
        stdin.write_all(b"quit\n").unwrap();
        drop(stdin);
        let bye = self.next("bye", "quit");
        assert_eq!(bye["held"], Value::Array(vec![]), "GTK still holds {bye}");
        assert_eq!(bye["announced"], true);
        let until = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < until, "The receiver did not exit");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "The receiver exited with {status}");
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// What the iPad would say: every finger, each time.
struct Hand {
    input: Channel,
    area: CaptureGeometry,
    number: u32,
}

impl Hand {
    fn say(&mut self, fingers: &[(u8, FingerPhase, u16, u16)]) {
        self.number += 1;
        let fingers = fingers
            .iter()
            .map(|&(contact, phase, x_norm, y_norm)| Finger {
                contact,
                phase,
                x_norm,
                y_norm,
                radius: 300,
            })
            .collect();
        let message = Fingers {
            number: self.number,
            client_time_us: 0,
            fingers,
        };
        self.input.fingers(SESSION, &message, self.area, false);
    }

    fn at(&self, x_norm: u16, y_norm: u16) -> (i32, i32) {
        norm_to_output_pixel(x_norm, y_norm, self.area)
    }
}

fn wait_for_original(original: &layout::Layout) {
    let until = Instant::now() + Duration::from_secs(4);
    while !desktop_layout().unwrap().matches(original) {
        assert!(Instant::now() < until, "The extra monitor was not removed");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "scripts/test-linux-wayland.sh --touch starts a private compositor, portal and GTK window"]
fn two_fingers_and_deck_shortcuts_reach_a_gtk_window_on_the_granted_second_screen() {
    exercise_input(Touch::Ready);
}

#[test]
#[ignore = "scripts/test-linux-wayland.sh --touch-fallback uses GNOME without an EIS touchscreen"]
fn a_grant_without_a_touchscreen_keeps_the_pointer_and_shortcuts() {
    exercise_input(Touch::Missing);
}

fn exercise_input(expected: Touch) {
    use FingerPhase::{Cancelled, Down, Lifted};
    guard();
    let mut shared = SharedControl::new(0, 5_000_000);
    let options = Options {
        input: true,
        deck: true,
        extend: Some("2360x1240".parse().unwrap()),
        ..Default::default()
    };
    install(&mut shared, Some(options.clone()), &Default::default()).unwrap();
    let host = shared.linux.as_ref().unwrap();
    let original = desktop_layout().unwrap();
    assert_eq!(original.0.len(), 1);
    assert_eq!(original.0[0].name, "Meta-0");
    assert_eq!(original.bounds(), (1024, 600));
    let input = host.input.clone();
    let advertised = || crate::transport::test_advertises_touch(&shared);
    // Without a grant there is no keyboard and no touchscreen on Wayland.
    assert!(!input.shortcut(&[29, 42], None, Some('k')));
    assert_eq!(input.touch(), Touch::Missing);
    assert!(!advertised());

    let deadline = Instant::now() + Duration::from_secs(30);
    let display = Mirror::open(host, &options, None, None, || Instant::now() < deadline).unwrap();
    let area = display.geometry().unwrap();
    assert_eq!((area.width, area.height), (2360, 1240));
    let panel = display.wayland_display.as_ref().unwrap();
    let monitor = panel.layout.screen(&panel.name).unwrap();
    assert_eq!((monitor.width, monitor.height), (2360, 1240));
    assert_eq!(desktop_layout().unwrap().0.len(), 2);
    let portal = display.portal.as_ref().unwrap();
    {
        let grant = portal.controls().unwrap().upgrade().unwrap();
        assert!(grant.keyboard, "The portal granted no keyboard");
        assert!(grant.touch, "The portal granted no touchscreen");
        assert!(grant.eis.get().is_some(), "Mutter gave the session no EIS");
    }
    let sharing = Sharing {
        host,
        shared: &shared,
        display,
    };
    sharing.attach(SESSION, &options).unwrap();
    sharing.display.retarget(&input, area);
    // A touchscreen can resume later than a keyboard or pointer. Observe
    // exactly the capability used in MORE_TOUCH, before any input is sent.
    let until = Instant::now() + EVENT;
    while advertised() != (expected == Touch::Ready) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(advertised(), expected == Touch::Ready);
    assert_eq!(input.touch(), expected);

    if expected == Touch::Ready {
        let remote = sharing.display.portal.as_ref().unwrap().controls().unwrap();
        let grant = remote.upgrade().unwrap();
        // Neither a new grant nor any input command refreshes the cached
        // capability here. Both changes must reach the next heartbeat.
        grant
            .eis
            .get()
            .unwrap()
            .without_region(|| assert!(!advertised()));
        assert!(advertised());
        drop(grant);
    }
    let mut receiver = Receiver::start(monitor);
    // GTK starts and paints with software rendering here.
    let ready = receiver.next_within("ready", "the window on the monitor", READY);
    eprintln!("GTK window on {} at {monitor:?}", ready["connector"]);
    let mut hand = Hand {
        input: input.clone(),
        area,
        number: 0,
    };

    assert_eq!(advertised(), expected == Touch::Ready);
    if expected == Touch::Missing {
        hand.say(&[(1, Down, 32768, 32768)]);
        hand.say(&[(1, Lifted, 32768, 32768)]);
        receiver.quiet("a grant is not an EIS touchscreen");
        assert!(!input.tick_needed());
    }

    // On GNOME without EIS touch the iPad sends pointer events. Verify
    // press, release and coordinates on the granted display on both versions.
    let mut pointer = input.clone();
    for (i, (x, y)) in [(16384, 32768), (49151, 52000)].into_iter().enumerate() {
        let at = hand.at(x, y);
        for (down, phase) in [
            (true, crate::input::PHASE_BEGAN),
            (false, crate::input::PHASE_ENDED),
        ] {
            let mut event = super::tests::movement((i as u32 + 1) * 2 + u32::from(!down), x, y);
            event.phase = phase;
            event.buttons = 1;
            pointer.relay(SESSION, &event, area, false);
            let click = receiver.next("click", "the iPad pointer");
            assert_eq!(click["down"], down);
            assert_eq!(click["button"], 1);
            assert!(
                (click["x"].as_f64().unwrap() - f64::from(at.0)).abs() <= 1.5,
                "{click}"
            );
            assert!(
                (click["y"].as_f64().unwrap() - f64::from(at.1)).abs() <= 1.5,
                "{click}"
            );
        }
    }
    // A Pencil menu click must use the tip's position, even if the
    // pointer has since moved elsewhere. Only this session may send it.
    let tip = crate::input::neutral::NormPoint { x: 28000, y: 19000 };
    assert!(!pointer.right_click(SESSION + 1, tip, area));
    assert!(pointer.right_click(SESSION, tip, area));
    let at = hand.at(tip.x, tip.y);
    for down in [true, false] {
        let click = receiver.next("click", "the Pencil menu");
        assert_eq!(click["button"], 3, "{click}");
        assert_eq!(click["down"], down, "{click}");
        assert!(
            (click["x"].as_f64().unwrap() - f64::from(at.0)).abs() <= 1.5,
            "{click}"
        );
        assert!(
            (click["y"].as_f64().unwrap() - f64::from(at.1)).abs() <= 1.5,
            "{click}"
        );
    }

    // Retry the press after the middle button has already lifted.
    // Nothing should be held when the next contact arrives.
    let mut drag = super::tests::movement(12, 14000, 31000);
    drag.buttons = 4;
    drag.phase = crate::input::PHASE_BEGAN;
    pointer.relay(SESSION, &drag, area, false);
    let down = receiver.next("click", "starting a Pencil drag");
    assert_eq!(down["button"], 2);
    assert_eq!(down["down"], true);
    assert!(!pointer.right_click(SESSION, tip, area));
    let mut lift = drag;
    lift.event_id += 1;
    lift.phase = crate::input::PHASE_ENDED;
    pointer.relay(SESSION, &lift, area, false);
    let up = receiver.next("click", "ending a Pencil drag");
    assert_eq!(up["button"], 2);
    assert_eq!(up["down"], false);
    pointer.relay(SESSION, &drag, area, false);
    receiver.quiet("a retried middle press after its lift");

    if expected == Touch::Ready {
        // Two independent fingers come down, each moves alone, then one lifts
        // while the other stays down and still moves.
        let (a, b) = ((16384, 16384), (49151, 49151));
        hand.say(&[(41, Down, a.0, a.1), (77, Down, b.0, b.1)]);
        let [first, second] = receiver.pair("begin", "two fingers down");
        assert_ne!(first.id, second.id);
        assert!(first.at(hand.at(a.0, a.1)), "{first:?}");
        assert!(second.at(hand.at(b.0, b.1)), "{second:?}");
        let a = (24576, 16384);
        hand.say(&[(41, Down, a.0, a.1), (77, Down, b.0, b.1)]);
        let moved = receiver.touch("the first finger moves");
        assert_eq!((moved.phase.as_str(), moved.id), ("update", first.id));
        assert!(moved.at(hand.at(a.0, a.1)), "{moved:?}");
        receiver.quiet("the second finger stays");
        let b = (49151, 32768);
        hand.say(&[(41, Down, a.0, a.1), (77, Down, b.0, b.1)]);
        let moved = receiver.touch("the second finger moves");
        assert_eq!((moved.phase.as_str(), moved.id), ("update", second.id));
        assert!(moved.at(hand.at(b.0, b.1)), "{moved:?}");
        hand.say(&[(41, Lifted, a.0, a.1), (77, Down, b.0, b.1)]);
        let lifted = receiver.touch("the first finger lifts");
        assert_eq!((lifted.phase.as_str(), lifted.id), ("end", first.id));
        receiver.quiet("the second finger stays down");
        assert!(input.tick_needed(), "The second finger is no longer held");
        let b = (40000, 40000);
        hand.say(&[(77, Down, b.0, b.1)]);
        let moved = receiver.touch("the remaining finger moves");
        assert_eq!((moved.phase.as_str(), moved.id), ("update", second.id));
        assert!(moved.at(hand.at(b.0, b.1)), "{moved:?}");
        hand.say(&[(77, Lifted, b.0, b.1)]);
        let lifted = receiver.touch("the second finger lifts");
        assert_eq!((lifted.phase.as_str(), lifted.id), ("end", second.id));
        assert!(!input.tick_needed());

        // A cancelled finger releases every finger that is down. Those still
        // named stay out until they lift; the next new touch works.
        let (c, d) = ((8000, 50000), (57000, 12000));
        hand.say(&[(90, Down, c.0, c.1), (91, Down, d.0, d.1)]);
        let down = receiver.pair("begin", "two more fingers down");
        hand.say(&[(90, Cancelled, c.0, c.1), (91, Down, d.0, d.1)]);
        let up = receiver.pair("end", "a cancel releases both");
        assert_eq!([up[0].id, up[1].id], [down[0].id, down[1].id]);
        assert!(!input.tick_needed());
        hand.say(&[(91, Down, 30000, 30000)]);
        receiver.quiet("a released finger stays out");
        hand.say(&[(91, Lifted, 30000, 30000)]);
        receiver.quiet("its lift sends nothing");
        let e = (32768, 32768);
        hand.say(&[(92, Down, e.0, e.1)]);
        let tap = receiver.touch("the next touch");
        assert_eq!(tap.phase, "begin");
        assert!(tap.at(hand.at(e.0, e.1)), "{tap:?}");
        hand.say(&[(92, Lifted, e.0, e.1)]);
        let end = receiver.touch("the next touch lifts");
        assert_eq!((end.phase.as_str(), end.id), ("end", tap.id));
    }
    assert_eq!(advertised(), expected == Touch::Ready);
    // The Deck presses its chords through this call when the device shares
    // a screen: the portal's keyboard, not uinput or another session.
    receiver.wait_for_focus();
    assert!(input.shortcut(&[29, 42], None, Some('k')));
    let keys = receiver.chord(
        &[
            (true, 37),
            (true, 50),
            (true, 45),
            (false, 45),
            (false, 50),
            (false, 37),
        ],
        "Ctrl+Shift+K",
    );
    let k = &keys[2];
    assert_eq!(
        k["keyval"].as_str().map(str::to_lowercase).as_deref(),
        Some("k")
    );
    assert_eq!(k["state"], serde_json::json!(["control", "shift"]), "{k}");
    // A named key, as the Deck sends Home, goes by its code.
    assert!(input.shortcut(&[29], Some(102), None));
    let keys = receiver.chord(
        &[(true, 37), (true, 110), (false, 110), (false, 37)],
        "Ctrl+Home",
    );
    assert_eq!(keys[1]["keyval"], "Home");
    assert_eq!(keys[1]["state"], serde_json::json!(["control"]));
    // A Deck shortcut borrows a modifier already held on the iPad. The
    // receiver must keep seeing it until the original key actually lifts.
    let mut ctrl = super::tests::movement(40, 0, 0);
    ctrl.kind = crate::input::KIND_KEY;
    ctrl.keycode = 0xe0;
    ctrl.phase = crate::input::PHASE_BEGAN;
    pointer.relay(SESSION, &ctrl, area, false);
    receiver.chord(&[(true, 37)], "Ctrl held on the iPad");
    assert!(input.shortcut(&[29], Some(102), None));
    let keys = receiver.chord(&[(true, 110), (false, 110)], "Home with Ctrl held");
    assert_eq!(keys[0]["state"], serde_json::json!(["control"]));
    assert!(input.shortcut(&[], Some(107), None));
    let keys = receiver.chord(&[(true, 115), (false, 115)], "End before Ctrl lifts");
    assert_eq!(keys[0]["state"], serde_json::json!(["control"]));
    ctrl.phase = crate::input::PHASE_ENDED;
    ctrl.event_id += 1;
    pointer.relay(SESSION, &ctrl, area, false);
    receiver.chord(&[(false, 37)], "Ctrl lifted on the iPad");
    receiver.quiet("no key stays down");

    // Ending the session lifts what is still down, and nothing more
    // reaches the window: neither fingers nor keys.
    if expected == Touch::Ready {
        let (f, g) = ((12000, 12000), (52000, 52000));
        hand.say(&[(100, Down, f.0, f.1), (101, Down, g.0, g.1)]);
        let down = receiver.pair("begin", "two fingers before detach");
        sharing.release_input();
        let up = receiver.pair("end", "detach releases both");
        assert_eq!([up[0].id, up[1].id], [down[0].id, down[1].id]);
    } else {
        sharing.release_input();
    }
    assert!(!advertised());
    assert_eq!(input.touch(), Touch::Missing);
    assert!(!input.tick_needed());
    assert!(!input.shortcut(&[29], Some(102), None));
    hand.say(&[(102, Down, 32768, 32768)]);
    assert!(!pointer.right_click(SESSION, tip, area));
    receiver.quiet("nothing after detach");

    receiver.finish();
    drop(sharing);
    wait_for_original(&original);
}
