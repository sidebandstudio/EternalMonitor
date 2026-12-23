use std::io::Write;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;

use super::socket::server::Peer;
use super::*;

const PASSWORD: &str = "h7Kp2wQx";

/// As much of OBS as the buttons need. It ends with the test's process.
struct Sample {
    port: u16,
    /// What it was asked to do, besides questions.
    done: Mutex<Vec<(String, Value)>>,
    live: AtomicBool,
    connection: Mutex<Option<TcpStream>>,
}

impl Sample {
    fn open() -> Arc<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let obs = Arc::new(Self {
            port: listener.local_addr().unwrap().port(),
            done: Mutex::default(),
            live: AtomicBool::new(false),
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
            let (answer, event) = match what.as_str() {
                "GetSceneList" => (
                    json!({"currentProgramSceneName": "Talking", "scenes": [
                        {"sceneName": "Break", "sceneUuid": "c", "sceneIndex": 0},
                        {"sceneName": "Talking", "sceneUuid": "a", "sceneIndex": 1}]}),
                    None,
                ),
                "GetRecordStatus" => (
                    json!({"outputActive": true, "outputPaused": false, "outputDuration": 62_000}),
                    None,
                ),
                "GetStreamStatus" => (json!({"outputActive": live, "outputDuration": 0}), None),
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
    assert_eq!(names, ["Record", "Go live", "Talking", "Break", "Mic/Aux"]);

    let recording = looks(&mut obs, &action("record"), Look::Hot).says.unwrap();
    let recording = recording.spoken(crate::i18n::Lang::En);
    assert!(recording.starts_with("Recording 1:0"), "{recording}");

    looks(&mut obs, &talking(), Look::On);
    // Its name changed since the button was made.
    let pause = Do::new("obs", "scene", json!({"scene": "Pause", "id": "c"}));
    obs.press(&pause, Part::Middle).unwrap();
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
    assert!(obs.press(&gone, Part::Middle).is_err());
}

#[test]
fn going_live_takes_a_second_press() {
    let sample = Sample::open();
    let mut obs = connected(&sample);
    let live = action("live");
    obs.press(&live, Part::Middle).unwrap();
    assert_eq!(obs.face(&live).now.look, Look::Ask);
    assert!(sample.done.lock().is_empty());
    obs.press(&live, Part::Middle).unwrap();
    looks(&mut obs, &live, Look::Hot);

    // Too late for a second one.
    sample.live.store(false, Ordering::SeqCst);
    obs.seen.live = Output::Off;
    obs.asked = Instant::now().checked_sub(SURE);
    assert_ne!(obs.face(&live).now.look, Look::Ask);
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
