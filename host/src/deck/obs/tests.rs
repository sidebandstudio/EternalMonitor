use std::io::Write;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;

use super::super::source::Part;
use super::socket::server::Peer;
use super::*;

const PASSWORD: &str = "h7Kp2wQx";

/// As much of OBS as the buttons need. It ends with the test's process.
struct Sample {
    port: u16,
    /// What it was asked to do, besides questions.
    done: Mutex<Vec<(String, Value)>>,
    live: AtomicBool,
    /// The stream's service is gone.
    lost: AtomicBool,
    recording: AtomicBool,
    replay: AtomicBool,
    replay_disabled: AtomicBool,
    /// It hears everything and answers nothing.
    quiet: AtomicBool,
    connection: Mutex<Option<TcpStream>>,
}

impl Sample {
    fn open() -> Arc<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let obs = Arc::new(Self {
            port: listener.local_addr().unwrap().port(),
            done: Mutex::default(),
            live: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            recording: AtomicBool::new(true),
            replay: AtomicBool::new(false),
            replay_disabled: AtomicBool::new(false),
            quiet: AtomicBool::new(false),
            connection: Mutex::default(),
        });
        let inside = Arc::clone(&obs);
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                *inside.connection.lock() = stream.try_clone().ok();
                inside.talk(Peer::accept(stream));
            }
        });
        obs
    }

    /// Something happened in OBS.
    fn tell(&self, event: &str, about: Value) {
        let event = json!({"op": 5, "d": {"eventType": event, "eventData": about}});
        let stream = self.connection.lock();
        Peer::on(stream.as_ref().unwrap().try_clone().unwrap()).text(&event.to_string());
    }

    fn talk(&self, mut peer: Peer) {
        peer.text(
            r#"{"op":0,"d":{"obsWebSocketVersion":"5.5.2","rpcVersion":1,"authentication":{
                "challenge":"+IxH4CnCiqpX1rM9scsNynZzbOe4KhDeYcTNS3PDaeY=",
                "salt":"lM1GncleQOaCu9lT1yeUZhFYnqhsLLP1G5lAGo3ixaI="}}}"#,
        );
        let Some(about) = peer.hear() else { return };
        let about: Value = serde_json::from_str(&about).unwrap();
        // The proof for PASSWORD, worked out elsewhere.
        if about["d"]["authentication"] != "eI5+SV/f+JOzaBFFOsN2P+C59UmLaQ+KqyzIwHVwpoA=" {
            peer.send(0x88, &4009u16.to_be_bytes());
            return;
        }
        peer.text(r#"{"op":2,"d":{"negotiatedRpcVersion":1}}"#);
        while let Some(asked) = peer.hear() {
            let asked: Value = serde_json::from_str(&asked).unwrap();
            let what = asked["d"]["requestType"].as_str().unwrap().to_string();
            let with = &asked["d"]["requestData"];
            let live = self.live.load(Ordering::SeqCst);
            let lost = self.lost.load(Ordering::SeqCst);
            let recording = self.recording.load(Ordering::SeqCst);
            if self.quiet.load(Ordering::SeqCst) {
                continue;
            }
            let (answer, event) = match what.as_str() {
                "GetSceneList" => (
                    json!({"currentProgramSceneName": "Talking", "scenes": [
                        {"sceneName": "Break", "sceneUuid": "c", "sceneIndex": 0},
                        {"sceneName": "Talking", "sceneUuid": "a", "sceneIndex": 1}]}),
                    None,
                ),
                "GetRecordStatus" => (
                    json!({"outputActive": recording, "outputPaused": false, "outputDuration": 62_000}),
                    None,
                ),
                "GetReplayBufferStatus" if self.replay_disabled.load(Ordering::SeqCst) => {
                    (Value::Null, None)
                }
                "GetReplayBufferStatus" => (
                    json!({"outputActive": self.replay.load(Ordering::SeqCst)}),
                    None,
                ),
                "StartReplayBuffer" | "StopReplayBuffer" => {
                    let on = what == "StartReplayBuffer";
                    self.replay.store(on, Ordering::SeqCst);
                    let state = if on {
                        "OBS_WEBSOCKET_OUTPUT_STARTED"
                    } else {
                        "OBS_WEBSOCKET_OUTPUT_STOPPED"
                    };
                    (
                        json!({}),
                        Some((
                            "ReplayBufferStateChanged",
                            json!({"outputActive":on,"outputState":state}),
                        )),
                    )
                }
                "SaveReplayBuffer" => (
                    json!({}),
                    Some(("ReplayBufferSaved", json!({"savedReplayPath":"private"}))),
                ),
                "GetStreamStatus" => (
                    json!({"outputActive": live, "outputReconnecting": lost, "outputDuration": 0}),
                    None,
                ),
                "GetInputList" => (
                    json!({"inputs": [{"inputName": "Mic/Aux"}, {"inputName": "Picture"}]}),
                    None,
                ),
                "GetInputMute" if with["inputName"] == "Mic/Aux" => {
                    (json!({"inputMuted": true}), None)
                }
                "GetInputMute" => (Value::Null, None),
                "SetCurrentProgramScene" => (
                    json!({}),
                    Some(("CurrentProgramSceneChanged", with.clone())),
                ),
                "StartStream" => {
                    self.live.store(true, Ordering::SeqCst);
                    let started = json!({"outputState": "OBS_WEBSOCKET_OUTPUT_STARTED"});
                    (json!({}), Some(("StreamStateChanged", started)))
                }
                _ => (json!({}), None),
            };
            if !what.starts_with("Get") {
                self.done.lock().push((what.clone(), with.clone()));
            }
            let ok = !answer.is_null();
            peer.text(
                &json!({"op": 7, "d": {"requestType": what, "requestId": asked["d"]["requestId"],
                    "requestStatus": {"result": ok}, "responseData": answer}})
                .to_string(),
            );
            if let Some((name, about)) = event {
                peer.text(
                    &json!({"op": 5, "d": {"eventType": name, "eventData": about}}).to_string(),
                );
            }
        }
    }
}

#[track_caller]
fn until<T>(mut found: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "it never came");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[track_caller]
fn at(link: &Link, stage: Stage) {
    until(|| (link.seen().stage == stage && !link.seen().trying).then_some(()));
}

/// Set up with the right password.
fn connected(obs: &Sample) -> Obs {
    let link = Link::on(obs.port);
    link.set_up(true);
    link.try_password(PASSWORD);
    at(&link, Stage::Connected);
    link.set_up(false);
    Obs::new(link)
}

#[track_caller]
fn looks(obs: &mut Obs, what: &Do, look: Look) -> Now {
    until(|| {
        obs.refresh();
        Some(obs.face(what).now).filter(|now| now.look == look)
    })
}

fn talking() -> Do {
    Do::new("obs", "scene", json!({"scene": "Talking", "id": "a"}))
}

#[test]
fn it_is_set_up_with_the_password_and_keeps_it() {
    let folder = tempdir("obs-set-up");
    let obs = Sample::open();
    let link = Link::on(obs.port);
    link.open(&folder);
    assert_eq!(link.seen().stage, Stage::Unused);
    link.set_up(true);
    // It finds OBS by itself.
    at(&link, Stage::Asks { wrong: false });
    link.try_password("4455");
    at(&link, Stage::Asks { wrong: true });
    link.try_password(&format!(" {PASSWORD}\n"));
    at(&link, Stage::Connected);
    link.end();

    if super::seal(PASSWORD).is_err() {
        // As in Windows' sessions over SSH: it works until the end.
        println!("nothing can be sealed in this session");
        return;
    }
    let kept = std::fs::read_to_string(folder.join("obs.json")).unwrap();
    assert_eq!(kept.contains(PASSWORD), !cfg!(windows));
    let next = Arc::new(Link::default());
    next.open(&folder);
    assert_eq!(next.seen().stage, Stage::Silent);
    next.look();
    at(&next, Stage::Connected);
    next.forget();
    assert_eq!(next.seen(), Seen::default());
    assert!(!folder.join("obs.json").exists());
    let _ = std::fs::remove_dir(&folder);
}

/// On Windows only the user whose password it is can read it.
#[cfg(not(windows))]
#[test]
fn what_an_earlier_version_kept_about_obs_is_read() {
    let old = "tests/fixtures/old/0.4.0-beta.235/changed";
    let link = Link::default();
    link.open(&Path::new(env!("CARGO_MANIFEST_DIR")).join(old));
    assert_eq!(link.seen().stage, Stage::Silent, "it is set up");
}

fn tempdir(name: &str) -> std::path::PathBuf {
    let folder = std::env::temp_dir().join(format!("eternal-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

#[test]
fn its_scenes_sound_and_recording_become_buttons() {
    let sample = Sample::open();
    let mut obs = connected(&sample);
    let microphone = Do::new("obs", "mute", json!({"input": "Mic/Aux"}));
    looks(&mut obs, &microphone, Look::Muted);
    let names: Vec<_> = obs.offers()[0]
        .offers
        .iter()
        .map(|offer| offer.face.name.spoken(crate::i18n::Lang::En))
        .collect();
    // The picture makes no sound.
    assert_eq!(
        names,
        [
            "Record",
            "Go live",
            "Replay buffer",
            "Save replay",
            "Talking",
            "Break",
            "Mic/Aux"
        ]
    );

    let recording = looks(&mut obs, &action("record"), Look::Hot).says.unwrap();
    let recording = recording.spoken(crate::i18n::Lang::En);
    assert!(recording.starts_with("Recording 1:0"), "{recording}");

    looks(&mut obs, &talking(), Look::On);
    // Its name changed since the button was made.
    let pause = Do::new("obs", "scene", json!({"scene": "Pause", "id": "c"}));
    obs.press(&pause, &Press::on(Part::Middle)).unwrap();
    looks(&mut obs, &pause, Look::On);
    looks(&mut obs, &talking(), Look::Plain);
    assert_eq!(
        *sample.done.lock(),
        [(
            "SetCurrentProgramScene".into(),
            json!({"sceneName": "Break"})
        )]
    );
    let gone = Do::new("obs", "scene", json!({"scene": "Outside"}));
    assert_eq!(obs.face(&gone).now.look, Look::Gone);
    assert!(obs.press(&gone, &Press::on(Part::Middle)).is_err());
}

/// A finger on the button `ms` after `start`, which saw what the button said
/// to a press then.
fn tap(obs: &mut Obs, what: &Do, start: Instant, ms: u64) {
    let at = start + Duration::from_millis(ms);
    let saw = obs.tap(what, at).map(|tap| tap.name().to_string());
    pressed(obs, what, at, saw);
}

fn pressed(obs: &mut Obs, what: &Do, at: Instant, saw: Option<String>) {
    let part = Part::Middle;
    obs.press(
        what,
        &Press {
            part,
            at,
            saw,
            click: None,
        },
    )
    .unwrap();
}

fn orders(sample: &Sample) -> Vec<String> {
    let done = sample.done.lock();
    done.iter().map(|(what, _)| what.clone()).collect()
}

#[test]
fn replay_only_saves_while_active_and_never_invents_a_timer() {
    let sample = Sample::open();
    let mut obs = connected(&sample);
    let (buffer, save) = (action("replay_buffer"), action("save_replay"));
    let now = looks(&mut obs, &buffer, Look::Plain);
    assert_eq!((now.says, now.tap), (Some(say("Off")), Some("start")));
    assert_eq!(obs.face(&save).now.look, Look::Gone);
    assert!(obs.press(&save, &Press::on(Part::Middle)).is_err());
    let start = Instant::now();
    tap(&mut obs, &buffer, start, 0);
    let now = looks(&mut obs, &buffer, Look::Hot);
    assert_eq!((now.says, now.tap), (Some(say("On")), Some("end")));
    tap(&mut obs, &save, start, 50);
    assert_eq!(
        looks(&mut obs, &save, Look::On).says,
        Some(say("Replay saved"))
    );
    // Starting, saving, and another rapid press must not stop the buffer.
    tap(&mut obs, &buffer, start, 300);
    pressed(
        &mut obs,
        &buffer,
        start + Duration::from_secs(2),
        Some("start".into()),
    );
    assert_eq!(orders(&sample), ["StartReplayBuffer", "SaveReplayBuffer"]);
    tap(&mut obs, &buffer, start, 3_000);
    looks(&mut obs, &buffer, Look::Plain);
    assert!(obs.press(&save, &Press::on(Part::Middle)).is_err());
    assert_eq!(
        orders(&sample),
        ["StartReplayBuffer", "SaveReplayBuffer", "StopReplayBuffer"]
    );
}

#[test]
fn a_running_buffer_is_found_on_connect_and_outside_changes_win() {
    let sample = Sample::open();
    sample.replay.store(true, Ordering::SeqCst);
    let mut obs = connected(&sample);
    let buffer = action("replay_buffer");
    assert_eq!(looks(&mut obs, &buffer, Look::Hot).tap, Some("end"));
    sample.tell(
        "ReplayBufferStateChanged",
        json!({"outputState":"OBS_WEBSOCKET_OUTPUT_STOPPED","outputActive":false}),
    );
    looks(&mut obs, &buffer, Look::Plain);
    pressed(&mut obs, &buffer, Instant::now(), Some("end".into()));
    assert!(orders(&sample).is_empty());
    sample.tell("ReplayBufferStateChanged", json!({"outputActive":true}));
    looks(&mut obs, &buffer, Look::Hot);
}

#[test]
fn missing_replay_output_does_not_disable_the_other_obs_buttons() {
    let sample = Sample::open();
    sample.replay_disabled.store(true, Ordering::SeqCst);
    let mut obs = connected(&sample);
    looks(&mut obs, &talking(), Look::On);
    let buffer = action("replay_buffer");
    assert_eq!(obs.face(&buffer).now.look, Look::Gone);
    assert_eq!(obs.face(&buffer).now.tap, None);
    assert!(obs.press(&buffer, &Press::on(Part::Middle)).is_err());
    assert!(orders(&sample).is_empty());
    sample.replay_disabled.store(false, Ordering::SeqCst);
    sample.tell("CurrentProfileChanged", json!({}));
    looks(&mut obs, &buffer, Look::Plain);
}

#[test]
fn going_live_and_ending_it_take_a_second_press_that_could_read_the_question() {
    let sample = Sample::open();
    let mut obs = connected(&sample);
    let (live, start) = (action("live"), Instant::now());
    looks(&mut obs, &live, Look::Plain);
    assert_eq!(obs.face(&live).now.tap, Some("ask_to_start"));
    tap(&mut obs, &live, start, 0);
    let now = obs.face(&live).now;
    assert_eq!((now.look, now.tap), (Look::Ask, Some("start")));
    // A double tap, before and after the device heard of the question.
    pressed(
        &mut obs,
        &live,
        start + Duration::from_millis(150),
        Some("ask_to_start".into()),
    );
    tap(&mut obs, &live, start, 300);
    assert_eq!(orders(&sample), [""; 0]);
    tap(&mut obs, &live, start, 900);
    looks(&mut obs, &live, Look::Hot);
    assert_eq!(orders(&sample), ["StartStream"]);

    // Ending it asks as well.
    tap(&mut obs, &live, start, 3_000);
    let now = obs.face(&live).now;
    assert_eq!(now.says, Some(say("Tap again to end")));
    assert_eq!(orders(&sample).len(), 1);
    // Too late for a second one: it asks anew.
    tap(&mut obs, &live, start, 8_000);
    assert_eq!(orders(&sample).len(), 1);
    tap(&mut obs, &live, start, 9_000);
    assert_eq!(orders(&sample), ["StartStream", "StopStream"]);
}

/// Someone at the computer was faster.
#[test]
fn a_press_on_what_is_no_longer_so_does_nothing() {
    let sample = Sample::open();
    let mut obs = connected(&sample);
    let (record, start) = (action("record"), Instant::now());
    let now = looks(&mut obs, &record, Look::Hot);
    assert_eq!(now.tap, Some("end"));
    for saw in [Some("start".into()), None] {
        pressed(&mut obs, &record, start, saw);
    }
    assert_eq!(orders(&sample), [""; 0]);

    // One tap ends it. The second of a double tap starts no other one.
    tap(&mut obs, &record, start, 0);
    // OBS says so before it answers that way.
    let stopped = json!({"outputActive": false, "outputState": "OBS_WEBSOCKET_OUTPUT_STOPPED"});
    sample.tell("RecordStateChanged", stopped);
    looks(&mut obs, &record, Look::Plain);
    tap(&mut obs, &record, start, 200);
    assert_eq!(orders(&sample), ["StopRecord"]);
    tap(&mut obs, &record, start, 1_500);
    assert_eq!(orders(&sample), ["StopRecord", "StartRecord"]);
}

/// OBS says that the stream is on while it tries to reach the service.
#[test]
fn a_lost_stream_is_not_live() {
    let sample = Sample::open();
    sample.live.store(true, Ordering::SeqCst);
    let mut obs = connected(&sample);
    let live = action("live");
    looks(&mut obs, &live, Look::Hot);
    let state = |state: &str| json!({"outputActive": true, "outputState": state});
    sample.lost.store(true, Ordering::SeqCst);
    let reconnecting = state("OBS_WEBSOCKET_OUTPUT_RECONNECTING");
    sample.tell("StreamStateChanged", reconnecting);
    let now = looks(&mut obs, &live, Look::Warn);
    assert_eq!(now.says, Some(say("Reconnecting")));
    assert_eq!(now.tap, Some("ask_to_end"));
    // It says so before it answers that way.
    let back = state("OBS_WEBSOCKET_OUTPUT_RECONNECTED");
    sample.tell("StreamStateChanged", back);
    looks(&mut obs, &live, Look::Hot);
}

/// What OBS says happened counts, whatever it answers right then.
#[test]
fn a_recording_is_paused_and_ended_when_obs_says_so() {
    let sample = Sample::open();
    let mut obs = connected(&sample);
    let record = action("record");
    looks(&mut obs, &record, Look::Hot);
    for (state, says) in [
        ("PAUSED", "Paused"),
        ("RESUMED", "Recording"),
        ("STOPPED", "Off"),
        ("STARTED", "Recording"),
    ] {
        let state = format!("OBS_WEBSOCKET_OUTPUT_{state}");
        sample.tell("RecordStateChanged", json!({"outputState": state}));
        until(|| {
            obs.refresh();
            let now = obs.face(&record).now.says;
            let now = now.map(|now| now.spoken(crate::i18n::Lang::En));
            now.filter(|now| now.starts_with(says))
        });
    }
}

#[test]
fn a_question_obs_does_not_answer_is_not_called_undone() {
    let sample = Sample::open();
    let mut obs = connected(&sample);
    looks(&mut obs, &talking(), Look::On);
    sample.quiet.store(true, Ordering::SeqCst);
    let asked = obs.press(&talking(), &Press::on(Part::Middle));
    assert_eq!(asked, Err(no_answer()));
}

/// The first try has no password, and can still be under way then.
#[test]
fn a_password_typed_during_a_try_is_the_next_one() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let link = Link::on(listener.local_addr().unwrap().port());
    link.set_up(true);
    let mut peer = Peer::accept(listener.accept().unwrap().0);
    link.try_password(PASSWORD);
    let hello = r#"{"op":0,"d":{"obsWebSocketVersion":"5.5.2","rpcVersion":1,"authentication":{
        "challenge":"a","salt":"b"}}}"#;
    peer.text(hello);
    assert_eq!(peer.hear(), None);
    listener.set_nonblocking(true).unwrap();
    let stream = until(|| listener.accept().ok()).0;
    stream.set_nonblocking(false).unwrap();
    let mut peer = Peer::accept(stream);
    peer.text(hello);
    let about: Value = serde_json::from_str(&peer.hear().unwrap()).unwrap();
    assert!(about["d"]["authentication"].is_string());
    link.end();
}

/// The answer to the last try can come after someone disconnected it.
#[test]
fn obs_stays_disconnected() {
    let folder = tempdir("obs-forget");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let link = Link::on(listener.local_addr().unwrap().port());
    link.open(&folder);
    link.set_up(true);
    let mut peer = Peer::accept(listener.accept().unwrap().0);
    peer.text(r#"{"op":0,"d":{"obsWebSocketVersion":"5.5.2","rpcVersion":1}}"#);
    peer.hear().unwrap();
    link.forget();
    link.set_up(false);
    peer.text(r#"{"op":2,"d":{"negotiatedRpcVersion":1}}"#);
    // It hangs up, and keeps nothing.
    assert_eq!(peer.hear(), None);
    at(&link, Stage::Unused);
    assert!(!folder.join("obs.json").exists());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_closed_obs_is_tried_once_a_second_however_many_look() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let link = Link::on(listener.local_addr().unwrap().port());
    let tries = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counted = Arc::clone(&tries);
    std::thread::spawn(move || {
        while listener.accept().is_ok() {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    link.set_up(true);
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(2_500) {
        link.look();
        std::thread::sleep(Duration::from_millis(50));
    }
    link.end();
    let tries = tries.load(Ordering::SeqCst);
    assert!((2..=4).contains(&tries), "{tries}");
}

#[test]
fn the_buttons_wait_for_obs_to_come_back() {
    let sample = Sample::open();
    let mut obs = connected(&sample);
    looks(&mut obs, &talking(), Look::On);
    // It says goodbye, as OBS does when it quits.
    let mut connection = sample.connection.lock().take().unwrap();
    connection.write_all(&[0x88, 0]).unwrap();
    drop(connection);
    let now = looks(&mut obs, &talking(), Look::Gone);
    assert_eq!(now.says, Some(say("OBS is closed")));
    looks(&mut obs, &talking(), Look::On);
}

/// The rules above, with OBS itself. It wants one that nothing hangs on, with
/// two scenes, one input that makes sound, and a folder of its own for its
/// recordings. It never goes live. `EM_OBS` is the port, the password and that
/// folder, one per line; whoever starts it ends OBS at "close it" and starts
/// it again.
#[test]
#[ignore = "records with a real OBS for a moment"]
fn a_real_obs_does_what_a_press_asks() {
    let about = std::env::var("EM_OBS").expect("EM_OBS");
    let about: Vec<_> = about.lines().map(str::trim).collect();
    let [port, password, recordings] = about[..] else {
        panic!("port, password, folder");
    };
    let folder = tempdir("obs-real");
    let link = Link::on(port.parse().unwrap());
    link.open(&folder);
    link.set_up(true);
    at(&link, Stage::Asks { wrong: false });
    link.try_password("not this one");
    at(&link, Stage::Asks { wrong: true });
    link.try_password(password);
    at(&link, Stage::Connected);
    link.set_up(false);
    println!("password: asked for, refused, taken");

    let mut obs = Obs::new(link);
    let seen = until(|| {
        obs.refresh();
        let seen = &obs.seen;
        (seen.scenes.len() == 2 && seen.inputs.len() == 1).then(|| seen.clone())
    });
    assert_eq!((seen.recording, seen.live), (Output::Off, Output::Off));
    let on_air = |scene: &&Scene| scene.name == seen.on_air;
    let first = scene(seen.scenes.iter().find(on_air).unwrap());
    let second = scene(seen.scenes.iter().find(|s| !on_air(s)).unwrap());
    for (show, leave) in [(&second, &first), (&first, &second)] {
        obs.press(show, &Press::on(Part::Middle)).unwrap();
        looks(&mut obs, show, Look::On);
        looks(&mut obs, leave, Look::Plain);
    }
    println!("scenes: there and back");

    let sound = Do::new("obs", "mute", json!({ "input": seen.inputs[0].0 }));
    assert!(!seen.inputs[0].1);
    for look in [Look::Muted, Look::Plain] {
        obs.press(&sound, &Press::on(Part::Middle)).unwrap();
        looks(&mut obs, &sound, look);
    }
    println!("sound: muted and back");

    let files = || std::fs::read_dir(recordings).unwrap().count();
    let (record, before) = (action("record"), files());
    tap(&mut obs, &record, Instant::now(), 0);
    looks(&mut obs, &record, Look::Hot);
    std::thread::sleep(Duration::from_secs(3));
    let end = Instant::now();
    tap(&mut obs, &record, end, 0);
    let now = looks(&mut obs, &record, Look::Plain);
    assert_eq!(now.tap, Some("start"));
    // The rest of a double tap starts no other one.
    tap(&mut obs, &record, end, 900);
    std::thread::sleep(Duration::from_secs(2));
    looks(&mut obs, &record, Look::Plain);
    assert_eq!(files(), before + 1);
    println!("recording: one, ended by one tap");

    // The first press only asks.
    let live = action("live");
    tap(&mut obs, &live, Instant::now(), 0);
    let now = looks(&mut obs, &live, Look::Ask);
    assert_eq!(now.says, Some(say("Tap again to start")));
    looks(&mut obs, &live, Look::Plain);
    assert_eq!(obs.seen.live, Output::Off);
    println!("live: asked, never started");

    println!("close it");
    let now = looks(&mut obs, &first, Look::Gone);
    assert_eq!(now.says, Some(say("OBS is closed")));
    // Without the password again. OBS takes a while to start.
    let started = Instant::now();
    while obs.seen.stage != Stage::Connected {
        assert!(started.elapsed() < Duration::from_secs(60), "it never came");
        std::thread::sleep(Duration::from_millis(100));
        obs.refresh();
    }
    looks(&mut obs, &first, Look::On);
    println!("closed and back: true");
    obs.link.forget();
    assert_eq!(obs.link.seen(), Seen::default());
    let _ = std::fs::remove_dir_all(&folder);
}
