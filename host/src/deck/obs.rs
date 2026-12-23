//! Scenes, recording, streaming and sound of OBS Studio, over the WebSocket
//! server it has brought since version 28.

mod link;
mod socket;
#[cfg(test)]
mod tests;

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

pub(crate) use link::{Link, Output, Scene, Seen, Stage};

use super::source::{say, say_with, Do, Face, Group, Look, Now, Offer, Part, Source, Words};

/// Going live takes a second press within this time.
const SURE: Duration = Duration::from_secs(3);

pub(super) struct Obs {
    link: Arc<Link>,
    seen: Seen,
    /// Going live was pressed once.
    asked: Option<Instant>,
}

impl Obs {
    pub fn new(link: Arc<Link>) -> Self {
        Self {
            link,
            seen: Seen::default(),
            asked: None,
        }
    }

    fn asks_again(&self) -> bool {
        self.asked.is_some_and(|at| at.elapsed() < SURE)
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
    fn by(&self) -> &'static str {
        "obs"
    }

    fn refresh(&mut self) {
        self.link.look();
        self.seen = self.link.seen();
    }

    fn offers(&mut self) -> Vec<Group> {
        let mut what = Vec::new();
        if self.seen.stage == Stage::Connected {
            what.extend([action("record"), action("live")]);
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
            Output::Since(start) => Now::new(Look::Hot, words(&since(start))),
            Output::Paused => Now::new(Look::Hot, say("Paused")),
        };
        face.now = match (self.away(), what.what.as_str()) {
            (Some(why), _) => Now::new(Look::Gone, why),
            (None, "record") => running(self.seen.recording, |time| {
                say_with("Recording {time}", &[("time", time)])
            }),
            (None, "live") if self.asks_again() => Now::new(Look::Ask, say("Tap again to start")),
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
        face
    }

    fn press(&mut self, what: &Do, _: Part) -> Result<(), Words> {
        // As it is now: the last look may have been before a break.
        self.refresh();
        if let Some(why) = self.away() {
            return Err(why);
        }
        let gone = || say("Not in OBS any more");
        let (ask, with) = match what.what.as_str() {
            "record" if self.seen.recording == Output::Off => ("StartRecord", Value::Null),
            "record" => ("StopRecord", Value::Null),
            "live" if self.seen.live != Output::Off => ("StopStream", Value::Null),
            "live" if self.asks_again() => {
                self.asked = None;
                ("StartStream", Value::Null)
            }
            "live" => {
                self.asked = Some(Instant::now());
                return Ok(());
            }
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
