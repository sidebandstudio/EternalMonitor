//! Scenes, recording, streaming and sound of OBS Studio, over the WebSocket
//! server it has brought since version 28.

mod link;
mod socket;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

pub(crate) use link::{Link, Output, Scene, Seen, Stage};

use super::source::{
    no_answer, say, say_with, Do, Face, Group, Look, Now, Offer, Press, Source, Words,
};

/// Going live, and ending it, take a second press: not sooner than this
/// after the first, so that nobody does it with a double tap,
const READ: Duration = Duration::from_millis(500);
/// and not later than this.
const SURE: Duration = Duration::from_secs(4);
/// A second press this soon after one that was carried out belongs to it.
const SETTLES: Duration = Duration::from_secs(1);

pub(super) struct Obs {
    link: Arc<Link>,
    seen: Seen,
    /// The stream's button was pressed once: when, and whether the stream
    /// was on.
    asked: Option<(Instant, bool)>,
    /// A press of another output must not defeat the double-tap guard.
    done: HashMap<String, Instant>,
}

/// What a press on the stream or the recording would do. The button says it
/// to the device, and a press brings it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tap {
    AskToStart,
    Start,
    AskToEnd,
    End,
}

impl Tap {
    fn name(self) -> &'static str {
        match self {
            Self::AskToStart => "ask_to_start",
            Self::Start => "start",
            Self::AskToEnd => "ask_to_end",
            Self::End => "end",
        }
    }
}

impl Obs {
    pub fn new(link: Arc<Link>) -> Self {
        Self {
            link,
            seen: Seen::default(),
            asked: None,
            done: HashMap::new(),
        }
    }

    /// What a press on `what` does at that time, if it starts or ends
    /// something.
    fn tap(&self, what: &Do, at: Instant) -> Option<Tap> {
        if what.what == "record" {
            let off = self.seen.recording == Output::Off;
            return Some(if off { Tap::Start } else { Tap::End });
        }
        if what.what == "replay_buffer" {
            return self
                .seen
                .replay
                .map(|on| if on { Tap::End } else { Tap::Start });
        }
        let on = self.seen.live != Output::Off;
        let sure = self.asked.is_some_and(|(asked, was_on)| {
            was_on == on && at.saturating_duration_since(asked) < SURE
        });
        (what.what == "live").then_some(match (on, sure) {
            (false, false) => Tap::AskToStart,
            (false, true) => Tap::Start,
            (true, false) => Tap::AskToEnd,
            (true, true) => Tap::End,
        })
    }

    fn scene(&self, what: &Do) -> Option<&Scene> {
        let scenes = &self.seen.scenes;
        let id = what.text("id");
        let same = scenes
            .iter()
            .find(|scene| id.is_some() && scene.id.as_deref() == id);
        same.or_else(|| scenes.iter().find(|s| what.text("scene") == Some(&s.name)))
    }

    fn muted(&self, what: &Do) -> Option<bool> {
        let input = what.text("input")?;
        let found = self.seen.inputs.iter().find(|(name, _)| name == input);
        found.map(|(_, muted)| *muted)
    }

    /// Why it can't be used now.
    fn away(&self) -> Option<Words> {
        match self.seen.stage {
            Stage::Connected => None,
            Stage::Silent => Some(say("OBS is closed")),
            Stage::Unused | Stage::Asks { .. } => Some(say("Connect OBS on your computer")),
        }
    }
}

impl Drop for Obs {
    fn drop(&mut self) {
        self.link.end();
    }
}

fn action(what: &str) -> Do {
    Do::new("obs", what, Value::Null)
}

fn scene(scene: &Scene) -> Do {
    let mut with = json!({ "scene": scene.name });
    if let Some(id) = &scene.id {
        with["id"] = id.as_str().into();
    }
    Do::new("obs", "scene", with)
}

/// What a press does, in a sentence.
pub(super) fn does(what: &Do) -> Words {
    match what.what.as_str() {
        "record" => say("Starts and stops recording in OBS"),
        "replay_buffer" => say("Starts and stops the OBS replay buffer"),
        "save_replay" => say("Saves the last moments from the OBS replay buffer"),
        "live" => say("Starts and ends the stream in OBS. Asks for a second tap"),
        "scene" => say("Shows this scene in OBS"),
        _ => say("Turns this off and on in OBS"),
    }
}

/// How long it has been going on.
fn since(start: Instant) -> String {
    let seconds = start.elapsed().as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match hours {
        0 => format!("{minutes}:{seconds:02}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

impl Source for Obs {
    fn refresh(&mut self) {
        self.link.look();
        self.seen = self.link.seen();
    }

    fn offers(&mut self) -> Vec<Group> {
        let mut what = Vec::new();
        if self.seen.stage == Stage::Connected {
            what.extend([
                action("record"),
                action("live"),
                action("replay_buffer"),
                action("save_replay"),
            ]);
            what.extend(self.seen.scenes.iter().map(scene));
            let inputs = self.seen.inputs.iter();
            what.extend(inputs.map(|(name, _)| Do::new("obs", "mute", json!({ "input": name }))));
        }
        let offers = what.into_iter().map(|what| Offer {
            face: self.face(&what),
            what,
        });
        let offers = offers.collect();
        vec![Group {
            id: "obs",
            name: Words::Name("OBS".into()),
            offers,
            searching: false,
            note: self.away().map(|why| match self.seen.stage {
                Stage::Silent => why,
                _ => say("Scenes, recording and going live. Connect it on your computer first."),
            }),
        }]
    }

    fn face(&mut self, what: &Do) -> Face {
        let mut face = match what.what.as_str() {
            "record" => Face::new("record", say("Record")),
            "replay_buffer" => Face::new("reload", say("Replay buffer")),
            "save_replay" => Face::new("save", say("Save replay")),
            "live" => Face::new("live", say("Go live")),
            "scene" => {
                let name = self.scene(what).map(|scene| scene.name.as_str());
                let name = name.or(what.text("scene")).unwrap_or_default();
                Face::new("scene", Words::Name(name.into()))
            }
            "mute" => {
                let name = what.text("input").unwrap_or_default();
                Face::new("volume", Words::Name(name.into()))
            }
            _ => return super::unknown_face(),
        };
        let gone = || Now::new(Look::Gone, say("Not in OBS any more"));
        let running = |output, words: fn(&str) -> Words| match output {
            Output::Off => Now::new(Look::Plain, say("Off")),
            Output::Lost => Now::new(Look::Warn, say("Reconnecting")),
            Output::Since(start) => Now::new(Look::Hot, words(&since(start))),
            Output::Paused => Now::new(Look::Hot, say("Paused")),
        };
        let away = self.away();
        let tap = self.tap(what, Instant::now()).filter(|_| away.is_none());
        let sure = what.what == "live" && matches!(tap, Some(Tap::Start | Tap::End));
        face.now = match (away, what.what.as_str()) {
            (Some(why), _) => Now::new(Look::Gone, why),
            (None, "replay_buffer" | "save_replay") if self.seen.replay.is_none() => {
                Now::new(Look::Gone, say("Enable Replay Buffer in OBS"))
            }
            (None, "replay_buffer") if self.seen.replay == Some(true) => {
                Now::new(Look::Hot, say("On"))
            }
            (None, "replay_buffer") => Now::new(Look::Plain, say("Off")),
            (None, "save_replay") if self.seen.replay == Some(false) => {
                Now::new(Look::Gone, say("Start the replay buffer first"))
            }
            (None, "save_replay")
                if self
                    .seen
                    .replay_saved
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(2)) =>
            {
                Now::new(Look::On, say("Replay saved"))
            }
            (None, "save_replay") => Now::new(Look::Plain, say("Ready")),
            (None, "record") => running(self.seen.recording, |time| {
                say_with("Recording {time}", &[("time", time)])
            }),
            (None, "live") if sure && tap == Some(Tap::Start) => {
                Now::new(Look::Ask, say("Tap again to start"))
            }
            (None, "live") if sure => Now::new(Look::Ask, say("Tap again to end")),
            (None, "live") => running(self.seen.live, |time| {
                say_with("Live {time}", &[("time", time)])
            }),
            (None, "scene") => match self.scene(what) {
                Some(scene) if scene.name == self.seen.on_air => {
                    Now::new(Look::On, say("On screen"))
                }
                Some(_) => Now::default(),
                None => gone(),
            },
            (None, _) => match self.muted(what) {
                Some(true) => Now::new(Look::Muted, say("Muted")),
                Some(false) => Now::new(Look::Plain, say("On")),
                None => gone(),
            },
        };
        face.now.tap = tap.map(Tap::name);
        face
    }

    fn press(&mut self, what: &Do, press: &Press) -> Result<(), Words> {
        // As it is now: the last look may have been before a break.
        self.refresh();
        if let Some(why) = self.away() {
            return Err(why);
        }
        let gone = || say("Not in OBS any more");
        let tap = self.tap(what, press.at);
        if let Some(tap) = tap {
            let since = |at| press.at.saturating_duration_since(at);
            let again = self
                .done
                .get(&what.what)
                .is_some_and(|at| since(*at) < SETTLES);
            let unread = what.what == "live" && self.asked.is_some_and(|(at, _)| since(at) < READ);
            // It isn't as the button said any more. Now it says what is so.
            let other = press.saw.as_deref() != Some(tap.name());
            if again || unread || other {
                return Ok(());
            }
            if matches!(tap, Tap::AskToStart | Tap::AskToEnd) {
                self.asked = Some((press.at, tap == Tap::AskToEnd));
                return Ok(());
            }
            self.asked = None;
            self.done.insert(what.what.clone(), press.at);
        }
        let (ask, with) = match what.what.as_str() {
            "record" if tap == Some(Tap::Start) => ("StartRecord", Value::Null),
            "record" => ("StopRecord", Value::Null),
            "replay_buffer" | "save_replay" if self.seen.replay.is_none() => {
                return Err(say("Enable Replay Buffer in OBS"));
            }
            "replay_buffer" if tap == Some(Tap::Start) => ("StartReplayBuffer", Value::Null),
            "replay_buffer" => ("StopReplayBuffer", Value::Null),
            "save_replay" if self.seen.replay == Some(true) => ("SaveReplayBuffer", Value::Null),
            "save_replay" => return Err(say("Start the replay buffer first")),
            "live" if tap == Some(Tap::Start) => ("StartStream", Value::Null),
            "live" => ("StopStream", Value::Null),
            "scene" => {
                let scene = self.scene(what).ok_or_else(gone)?;
                ("SetCurrentProgramScene", json!({ "sceneName": scene.name }))
            }
            "mute" => {
                let muted = self.muted(what).ok_or_else(gone)?;
                let with = json!({ "inputName": what.text("input"), "inputMuted": !muted });
                ("SetInputMute", with)
            }
            _ => return Err(super::unknown()),
        };
        self.link.ask(ask, with).map_err(|why| match why {
            link::Failed::Closed => say("OBS is closed"),
            link::Failed::Refused => say("OBS couldn't do that."),
            link::Failed::Silent => no_answer(),
        })
    }
}

/// Whether OBS runs, where that can be told.
fn runs() -> Option<bool> {
    #[cfg(windows)]
    return Some(super::windows::runs("obs64.exe"));
    #[cfg(not(windows))]
    None
}

/// The password as it is kept: on Windows only this user of this computer
/// can read it, elsewhere the file is this user's alone.
fn seal(password: &str) -> io::Result<String> {
    #[cfg(windows)]
    return super::windows::seal(password.as_bytes()).map(|sealed| {
        use base64::prelude::{Engine, BASE64_STANDARD};
        BASE64_STANDARD.encode(sealed)
    });
    #[cfg(not(windows))]
    Ok(password.into())
}

fn unseal(kept: &str) -> Option<String> {
    #[cfg(windows)]
    return {
        use base64::prelude::{Engine, BASE64_STANDARD};
        let sealed = BASE64_STANDARD.decode(kept).ok()?;
        String::from_utf8(super::windows::unseal(&sealed)?).ok()
    };
    #[cfg(not(windows))]
    Some(kept.into())
}

/// Writes a file nobody else on this computer can read.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}
