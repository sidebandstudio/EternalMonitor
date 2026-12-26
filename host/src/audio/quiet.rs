//! Keeps this computer silent while its sound plays on the device.
//!
//! macOS hands ScreenCaptureKit the sound before the output's volume, so
//! muting the output leaves the device's sound alone and needs no
//! permission. On Windows that depends on the output, and `moving` finds out.
//! A mute outlives the app that asked for it, though. So another
//! process does it: a second copy of this program that mutes the output,
//! waits for its standard input to end, and takes the mute back. The input
//! ends when the app lets go of it and also when the app crashes or is
//! killed, so the computer never stays silent.
//!
//! Windows keeps a mute even over a restart, and can end both processes at
//! once. There the helper also takes the mute back when Windows signs out or
//! an installer closes it, and a [`Note`] on the disk says what is silent
//! because of it. Without one nothing is muted. The app reads it when it
//! starts and when the helper ends too early, Windows has it read at the next
//! sign-in, and the uninstaller before it removes the app.
//!
//! What can't be read is no answer. Only an output that says it plays is let
//! go, and only a note that isn't there is empty.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod windows;

const HELPER_ARG: &str = "--keep-this-mac-quiet";
/// Only takes back what a [`Note`] says.
const PLAY_ARG: &str = "--let-this-computer-play";
/// Follows either of them once the helper is nobody's child: ending the app
/// together with the processes it started then leaves the helper.
#[cfg(windows)]
const APART: &str = "apart";
#[cfg(windows)]
const FILE: &str = "output-silenced.json";
const THIS: &str = if cfg!(target_os = "macos") {
    "this Mac"
} else {
    "this PC"
};
/// The helper's last line once the computer plays again.
const DONE: &str = "done";
/// How often the helper looks for another output.
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// How long the app waits for the computer to play again. It takes
/// milliseconds.
const DONE_WITHIN: Duration = Duration::from_secs(1);
/// Headphones that left while they were muted are unmuted when they are
/// back, if that is within this time after the app let go. Windows remembers
/// a mute for as long as they are away.
const AWAIT_OUTPUT: Duration = if cfg!(windows) {
    AWAY
} else {
    Duration::from_secs(3600)
};
/// An output that is away for longer isn't expected back.
const AWAY: Duration = Duration::from_secs(30 * 24 * 3600);
/// Windows writes to the disk a little later that an output plays again. A
/// power cut before that brings the mute back, so it stays noted so long.
const WRITTEN_WITHIN: Duration = Duration::from_secs(120);
/// How long the helper tries to read a note, or to reach Windows' sound
/// service, before it leaves that to the next start.
const READABLE_WITHIN: Duration = Duration::from_secs(600);
/// How often an output is asked to play again that says yes and stays muted.
const TRIES: u32 = 20;
/// macOS answers a change before the output has made it. How long one gets
/// to show it: twice when it is silenced and once when it plays again, all
/// inside [`DONE_WITHIN`].
const SETTLES: Duration = Duration::from_millis(250);

/// What was changed on an output that played.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Silenced {
    /// It took a mute, though it may not have shown it.
    mute: bool,
    /// The volume it had, if that was set to nothing.
    volume: Option<f32>,
}

/// An output that is silent because of this program.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Ours {
    output: String,
    silenced: Silenced,
    /// It plays again, and is only noted until Windows has written that down.
    plays: bool,
    /// When it was silenced or played again, in seconds since 1970.
    since: u64,
    /// It was seen silent. If it isn't any more, the user turned it up.
    #[serde(skip, default = "was_seen")]
    showed: bool,
    /// How often it was asked to play again.
    #[serde(skip)]
    tries: u32,
}

impl Ours {
    fn is_newer_than(&self, limit: Duration) -> bool {
        now().abs_diff(self.since) < limit.as_secs()
    }

    fn plays_now(&mut self) {
        (self.plays, self.since) = (true, now());
    }
}

fn was_seen() -> bool {
    true
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

trait Outputs {
    /// The output macOS plays on.
    fn current(&self) -> Option<String>;
    fn is_there(&self, output: &str) -> bool;
    /// `None` for an output without a mute.
    fn mute(&self, output: &str) -> Option<bool>;
    /// `None` for an output without a volume, such as many HDMI screens.
    fn volume(&self, output: &str) -> Option<f32>;
    /// False if the output can't be set.
    fn set_mute(&self, output: &str, mute: bool) -> bool;
    fn set_volume(&self, output: &str, volume: f32) -> bool;

    fn is_silent(&self, output: &str) -> bool {
        self.mute(output) == Some(true) || self.volume(output) == Some(0.0)
    }

    /// `None` for an output that can't be silenced.
    fn silence(&self, output: &str, settles: Duration) -> Option<Silenced> {
        let mute = self.set_mute(output, true);
        if mute && soon(settles, || self.mute(output) == Some(true)) {
            return Some(Silenced { mute, volume: None });
        }
        let volume = self.volume(output).filter(|_| self.set_volume(output, 0.0));
        if volume.is_some() {
            soon(settles, || self.volume(output) == Some(0.0));
        }
        (mute || volume.is_some()).then_some(Silenced { mute, volume })
    }

    /// Whether what was changed still keeps it silent. `None`: it doesn't say.
    fn is_kept_silent(&self, ours: &Ours) -> Option<bool> {
        match ours.silenced.volume {
            Some(_) => self.volume(&ours.output).map(|volume| volume == 0.0),
            None => self.mute(&ours.output),
        }
    }

    /// Only an output that wasn't muted is ever silenced, so a mute is taken
    /// back even if it never showed: it may still come. False if it refuses.
    fn restore(&self, output: &str, silenced: Silenced, settles: Duration) -> bool {
        let took = !silenced.mute || self.set_mute(output, false);
        if let Some(before) = silenced.volume {
            // Another volume is the user's.
            if [Some(0.0), Some(before)].contains(&self.volume(output)) {
                self.set_volume(output, before);
            }
        }
        soon(settles, || !self.is_silent(output));
        took
    }
}

/// Whether `shows` within `limit`.
fn soon(limit: Duration, mut shows: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if shows() {
            return true;
        }
        if started.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Which outputs are silent because of this program, in a file for as long as
/// there are any. The helper that wrote it last looks after them.
struct Note {
    file: PathBuf,
    owner: u32,
    /// Whether the next sign-in lets them play again.
    at_sign_in: Box<dyn Fn(bool) + Send>,
}

#[derive(Default, Serialize, Deserialize)]
struct Noted {
    owner: u32,
    outputs: Vec<Ours>,
}

impl Note {
    /// `None` if there is none. An error if there is one that can't be read.
    fn read(&self) -> std::io::Result<Option<Noted>> {
        let mut read = Ok(None);
        // A virus scanner can hold it for a moment.
        soon(SETTLES, || {
            read = match std::fs::read_to_string(&self.file) {
                Ok(text) => Ok(Some(text)),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            };
            read.is_ok()
        });
        let Some(text) = read? else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_str(&text)?))
    }

    /// False if the disk doesn't say so now.
    fn write(&self, outputs: &[Ours]) -> bool {
        if outputs.is_empty() {
            (self.at_sign_in)(false);
            return soon(SETTLES, || match std::fs::remove_file(&self.file) {
                Err(error) => error.kind() == ErrorKind::NotFound,
                Ok(()) => true,
            });
        }
        let noted = Noted {
            owner: self.owner,
            outputs: outputs.to_vec(),
        };
        let text = serde_json::to_string(&noted).expect("names and numbers");
        let written = soon(SETTLES, || {
            crate::settings::replace_file(&self.file, &text).is_ok()
        });
        if written {
            (self.at_sign_in)(true);
        }
        written
    }

    /// A newer helper looks after the outputs now.
    fn is_taken(&self) -> bool {
        matches!(self.read(), Ok(Some(noted)) if noted.owner != self.owner)
    }
}

/// Silences the current output, and only that. An output the user turned up
/// again, or had silent before, is the user's.
struct Silencer<O> {
    outputs: O,
    current: Option<String>,
    ours: Vec<Ours>,
    settles: Duration,
    note: Option<Note>,
}

impl<O: Outputs> Silencer<O> {
    /// With what an earlier helper left silent, if there is a `note`. An
    /// error if that can't be read or taken over: nothing is changed then.
    fn new(outputs: O, settles: Duration, note: Option<Note>) -> std::io::Result<Self> {
        let noted = note.as_ref().map_or(Ok(None), Note::read)?;
        let mut ours = noted.unwrap_or_default().outputs;
        // One that played again and is silent now lost that to a power cut.
        for ours in &mut ours {
            ours.plays &= outputs.is_kept_silent(ours) == Some(false);
        }
        let silencer = Self {
            outputs,
            current: None,
            ours,
            settles,
            note,
        };
        // From here on they are this helper's.
        let mut note = silencer.note.iter();
        if note.any(|note| !note.write(&silencer.ours)) {
            return Err(std::io::Error::other("the note stays another's"));
        }
        Ok(silencer)
    }

    /// False if there should be a note and isn't, or it is another's now.
    fn keep(&self) -> bool {
        let note = self.note.as_ref();
        note.is_none_or(|note| !note.is_taken() && note.write(&self.ours))
    }

    /// What it did, for the log.
    fn look(&mut self) -> Option<String> {
        let current = self.outputs.current();
        self.forget_the_users();
        self.give_back(current.as_deref());
        if current == self.current {
            return None;
        }
        let noted = self.note.is_some();
        if noted && (current.as_ref()).is_some_and(|it| self.outputs.mute(it).is_none()) {
            // Whether its user muted it isn't known yet: the next look says.
            self.current = None;
            return None;
        }
        self.current = current;
        let output = self.current.clone()?;
        if !self.outputs.is_there(&output) {
            return None;
        }
        if self.outputs.is_silent(&output) {
            return Some(format!("{THIS}'s output is silent already"));
        }
        // Noted first: this process may end at any moment.
        let before = self.ours.clone();
        (self.ours).retain(|ours| !ours.plays || ours.output != output);
        self.ours.push(Ours {
            output: output.clone(),
            silenced: Silenced {
                mute: true,
                volume: None,
            },
            plays: false,
            since: now(),
            showed: false,
            tries: 0,
        });
        if !self.keep() {
            self.ours = before;
            return Some(format!("{THIS} plays too: its mute can't be noted"));
        }
        let silenced = self.outputs.silence(&output, self.settles);
        let shows = self.outputs.is_silent(&output);
        match (silenced, self.ours.last_mut()) {
            (Some(silenced), Some(ours)) => (ours.silenced, ours.showed) = (silenced, shows),
            // It refused, but may have done it.
            _ if noted && self.outputs.mute(&output) != Some(false) => {}
            _ => drop(self.ours.pop()),
        }
        self.keep();
        let Some(silenced) = silenced else {
            return Some(format!("{THIS}'s output has no volume and plays too"));
        };
        Some(if shows {
            format!("{THIS} is silent: {silenced:?}")
        } else {
            format!("{THIS}'s output doesn't show that it is silent: {silenced:?}")
        })
    }

    /// One that was silent and says that it plays was turned up by the user.
    /// If it is silent again later, that is the user's too. A Mac takes only
    /// what it set, so there it makes no difference until the end.
    fn forget_the_users(&mut self) {
        if self.note.is_none() {
            return;
        }
        let outputs = &self.outputs;
        let mut changed = false;
        self.ours.retain_mut(|ours| {
            let silent = outputs.is_kept_silent(ours);
            let stays = if ours.plays {
                silent != Some(true) && ours.is_newer_than(WRITTEN_WITHIN)
            } else if ours.showed && silent == Some(false) {
                ours.plays_now();
                changed = true;
                true
            } else {
                ours.showed |= silent == Some(true);
                silent.is_some() || ours.is_newer_than(AWAY)
            };
            changed |= !stays;
            stays
        });
        if changed {
            self.keep();
        }
    }

    /// Lets every output but `except` play again. One that isn't there, or
    /// doesn't say that it plays, is kept for later.
    fn give_back(&mut self, except: Option<&str>) {
        let (outputs, noted, settles) = (&self.outputs, self.note.is_some(), self.settles);
        let mut changed = false;
        self.ours.retain_mut(|ours| {
            let output = ours.output.as_str();
            if ours.plays || Some(output) == except || !outputs.is_there(output) {
                return true;
            }
            let took = outputs.restore(output, ours.silenced, settles);
            if !noted {
                return false;
            }
            match outputs.is_kept_silent(ours) {
                Some(false) => {}
                // It takes it and is muted again at once: by somebody else.
                Some(true) if took && ours.tries >= TRIES => {}
                Some(true) if took => {
                    ours.tries += 1;
                    return true;
                }
                _ => return true,
            }
            ours.plays_now();
            changed = true;
            true
        });
        if changed {
            self.keep();
        }
    }

    /// Windows writes everything down as it ends, so only what is still
    /// silent stays noted.
    fn forget_what_plays(&mut self) {
        self.ours.retain(|ours| !ours.plays);
        self.keep();
    }

    /// Whether an output that is there is still silent because of this.
    fn holds_one(&self) -> bool {
        let mut silent = self.ours.iter().filter(|ours| !ours.plays);
        silent.any(|ours| self.outputs.is_there(&ours.output))
    }

    /// Lets every output that is there play again within `limit`. For the
    /// uninstaller: nothing of this program runs later.
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    fn finish(mut self, limit: Duration) -> bool {
        let play = soon(limit, || {
            self.forget_the_users();
            self.give_back(None);
            !self.holds_one()
        });
        self.forget_what_plays();
        if let Some(note) = &self.note {
            (note.at_sign_in)(false);
        }
        play
    }
}

/// Why the helper stops.
enum Ends {
    /// The app let go, or is gone.
    App,
    /// Windows ends this process once this is answered.
    #[cfg_attr(not(windows), allow(dead_code))]
    Now(Sender<()>),
}

/// Says when `input` ends.
fn follow(mut input: impl Read + Send + 'static, ends: Sender<Ends>) {
    std::thread::spawn(move || {
        let mut bytes = [0; 16];
        while matches!(input.read(&mut bytes), Ok(read) if read > 0) {}
        let _ = ends.send(Ends::App);
    });
}

/// Keeps the output silent until told that it `ends`, then lets it play again.
fn keep_quiet<O: Outputs>(
    mut silencer: Silencer<O>,
    ends: &Receiver<Ends>,
    mut say: impl FnMut(&str),
    every: Duration,
    await_output: Duration,
) {
    let end = loop {
        if let Some(what) = silencer.look() {
            say(&what);
        }
        match ends.recv_timeout(every) {
            Err(RecvTimeoutError::Timeout) => {}
            end => break end.unwrap_or(Ends::App),
        }
    };
    silencer.forget_the_users();
    silencer.give_back(None);
    say(DONE);
    match end {
        Ends::App => let_play(silencer, ends, every, await_output),
        Ends::Now(answer) => {
            silencer.forget_what_plays();
            let _ = answer.send(());
        }
    }
}

/// Lets those play again that weren't there so far, once they are, and
/// watches the others until Windows has written down that they play.
fn let_play<O: Outputs>(
    mut silencer: Silencer<O>,
    ends: &Receiver<Ends>,
    every: Duration,
    await_output: Duration,
) {
    let until = Instant::now() + await_output;
    loop {
        if silencer.note.as_ref().is_some_and(Note::is_taken) {
            return;
        }
        silencer.forget_the_users();
        silencer.give_back(None);
        if silencer.ours.is_empty() || Instant::now() >= until {
            return;
        }
        // No hurry for one that isn't there.
        let busy = silencer.note.is_none()
            || silencer.holds_one()
            || silencer.ours.iter().any(|ours| ours.plays);
        let every = if busy { every } else { every * 4 };
        match ends.recv_timeout(every) {
            Ok(Ends::Now(answer)) => {
                silencer.forget_what_plays();
                let _ = answer.send(());
                return;
            }
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(every),
            Ok(Ends::App) | Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Runs the helper and exits if this process was started as one. Before
/// anything else in `main`: it has no window, settings or log.
pub fn run_if_requested() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let quiet = match args.first() {
        Some(arg) if arg == HELPER_ARG => true,
        Some(arg) if arg == PLAY_ARG => false,
        _ => return,
    };
    #[cfg(windows)]
    if args.len() == 1 && windows::start_apart(args[0].as_ref()).is_ok() {
        std::process::exit(0);
    }
    // Ctrl+C in a terminal and a logout reach this process too. It ends with
    // its input, once the computer plays again.
    #[cfg(unix)]
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: ignoring a signal installs no handler.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    // Stays open: only a message ends the helper.
    let (tell, ends) = mpsc::channel();
    #[cfg(windows)]
    windows::watch(tell.clone());
    let started = Instant::now();
    let silencer = loop {
        match silencer() {
            Ok(silencer) => break silencer,
            // The app hears that this one ends, and lets its computer play.
            Err(_) if !quiet && started.elapsed() < READABLE_WITHIN => {
                std::thread::sleep(LOOK_EVERY);
            }
            Err(error) => {
                println!("{THIS} plays too: {error}");
                std::process::exit(1);
            }
        }
    };
    if quiet {
        let mut out = std::io::stdout();
        // The app may be gone by the last line.
        let say = move |line: &str| {
            let _ = writeln!(out, "{line}").and_then(|()| out.flush());
        };
        follow(std::io::stdin(), tell.clone());
        keep_quiet(silencer, &ends, say, LOOK_EVERY, AWAIT_OUTPUT);
    } else {
        let_play(silencer, &ends, LOOK_EVERY, AWAIT_OUTPUT);
    }
    std::process::exit(0);
}

#[cfg(target_os = "macos")]
fn silencer() -> std::io::Result<Silencer<mac::CoreAudio>> {
    Silencer::new(mac::CoreAudio, SETTLES, note())
}

#[cfg(windows)]
fn silencer() -> std::io::Result<Silencer<windows::Endpoints>> {
    let note = note().ok_or(std::io::Error::other("nowhere to note it"))?;
    // Windows forgets this as it starts it. Whoever ends well takes it back.
    if note.file.exists() {
        (note.at_sign_in)(true);
    }
    let outputs = windows::Endpoints::new().ok_or(std::io::Error::other("no sound service"))?;
    Silencer::new(outputs, SETTLES, Some(note))
}

/// A Mac needs none: nothing but a crash of the helper itself leaves it
/// silent.
#[cfg(target_os = "macos")]
fn note() -> Option<Note> {
    None
}

#[cfg(windows)]
fn note() -> Option<Note> {
    Some(Note {
        file: crate::settings::app_data_dir()?.join(FILE),
        owner: std::process::id(),
        at_sign_in: Box::new(windows::play_at_sign_in),
    })
}

/// Lets outputs play again that a helper left silent when it was ended, as in
/// a power cut. Called when the app starts and when its helper is gone early.
pub fn bring_back() {
    match note().map_or(Ok(None), |note| note.read()) {
        Ok(None) => return,
        Ok(Some(noted)) if noted.outputs.iter().all(|ours| ours.plays) => {}
        Ok(Some(_)) => tracing::info!("{THIS} was left silent; it plays again"),
        Err(error) => tracing::warn!(%error, "What is silent on {THIS} can't be read yet"),
    }
    if let Err(error) = helper(PLAY_ARG, Stdio::null) {
        tracing::warn!(%error, "{THIS} may still be silent");
    }
}

/// The same for the uninstaller, within `limit`. False if one stays silent.
#[cfg(windows)]
pub fn play_for_good(limit: Duration) -> bool {
    if note().is_none_or(|note| matches!(note.read(), Ok(None))) {
        return true;
    }
    silencer().is_ok_and(|silencer| silencer.finish(limit))
}

fn helper(arg: &str, pipe: fn() -> Stdio) -> std::io::Result<Child> {
    Command::new(std::env::current_exe()?)
        .arg(arg)
        .stdin(pipe())
        .stdout(pipe())
        .stderr(Stdio::null())
        .spawn()
}

/// This computer is silent until this is dropped.
pub struct Quiet {
    input: Option<std::process::ChildStdin>,
    done: mpsc::Receiver<()>,
}

impl Quiet {
    pub fn start() -> std::io::Result<Self> {
        let mut child = helper(HELPER_ARG, Stdio::piped)?;
        let input = child.stdin.take();
        let output = child.stdout.take();
        let (tell, done) = mpsc::channel();
        std::thread::spawn(move || {
            let mut plays = false;
            for line in output
                .into_iter()
                .flat_map(|output| BufReader::new(output).lines().map_while(Result::ok))
            {
                if line == DONE {
                    plays = true;
                    let _ = tell.send(());
                } else {
                    tracing::info!("Sound on the device: {line}");
                }
            }
            if !plays {
                tracing::warn!("What keeps {THIS} silent ended too early");
                bring_back();
            }
            let _ = child.wait();
        });
        Ok(Self { input, done })
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        self.input = None;
        // The next one must not find this one's mute and take it for the
        // user's.
        if self.done.recv_timeout(DONE_WITHIN) == Err(RecvTimeoutError::Timeout) {
            tracing::warn!("{THIS} didn't say in time that it plays again");
            bring_back();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, VecDeque};
    use std::sync::Arc;

    #[derive(Clone, Copy, PartialEq, Debug)]
    struct Output {
        muted: bool,
        volume: f32,
        has_mute: bool,
        has_volume: bool,
    }

    const SPEAKERS: Output = Output {
        muted: false,
        volume: 0.5,
        has_mute: true,
        has_volume: true,
    };

    /// Made-up outputs: these tests never touch this Mac's.
    #[derive(Default)]
    struct Desk {
        current: Option<String>,
        outputs: HashMap<String, Output>,
        /// A mute shows only once it was looked for this often.
        mute_after: usize,
        late: VecDeque<bool>,
        looks: usize,
        /// How often it still refuses to change a mute.
        refuses: usize,
        /// How often it still doesn't say whether it is silent.
        deaf: usize,
        stays_muted: bool,
    }

    #[derive(Clone, Default)]
    struct Fake(Arc<parking_lot::Mutex<Desk>>);

    impl Fake {
        fn with(outputs: &[(&str, Output)]) -> Self {
            let fake = Self::default();
            fake.0.lock().current = Some(outputs[0].0.into());
            for (name, output) in outputs {
                fake.0.lock().outputs.insert((*name).into(), *output);
            }
            fake
        }
        fn play_on(&self, name: &str) {
            self.0.lock().current = Some(name.into());
        }
        fn get(&self, name: &str) -> Output {
            self.0.lock().outputs[name]
        }
        fn change(&self, name: &str, change: impl FnOnce(&mut Output)) {
            change(self.0.lock().outputs.get_mut(name).unwrap());
        }
    }

    impl Outputs for Fake {
        fn current(&self) -> Option<String> {
            self.0.lock().current.clone()
        }
        fn is_there(&self, output: &str) -> bool {
            self.0.lock().outputs.contains_key(output)
        }
        fn mute(&self, name: &str) -> Option<bool> {
            let mut desk = self.0.lock();
            if desk.deaf > 0 {
                desk.deaf -= 1;
                return None;
            }
            if !desk.late.is_empty() {
                desk.looks += 1;
                if desk.looks > desk.mute_after {
                    desk.looks = 0;
                    let mute = desk.late.pop_front().unwrap();
                    desk.outputs.get_mut(name)?.muted = mute;
                }
            }
            let output = desk.outputs.get(name)?;
            output.has_mute.then_some(output.muted)
        }
        fn volume(&self, output: &str) -> Option<f32> {
            let mut desk = self.0.lock();
            if desk.deaf > 0 {
                desk.deaf -= 1;
                return None;
            }
            let output = *desk.outputs.get(output)?;
            output.has_volume.then_some(output.volume)
        }
        fn set_mute(&self, name: &str, mute: bool) -> bool {
            let mut desk = self.0.lock();
            if desk.refuses > 0 {
                desk.refuses -= 1;
                return false;
            }
            let (late, stays) = (desk.mute_after > 0, desk.stays_muted);
            let output = desk.outputs.get_mut(name).unwrap();
            if !output.has_mute {
                return false;
            }
            if late {
                desk.late.push_back(mute);
            } else {
                output.muted = mute || stays;
            }
            true
        }
        fn set_volume(&self, name: &str, volume: f32) -> bool {
            self.change(name, |output| output.volume = volume);
            self.get(name).has_volume
        }
    }

    fn silencer(desk: Fake, settles: Duration, note: Option<Note>) -> Silencer<Fake> {
        Silencer::new(desk, settles, note).unwrap()
    }

    /// Longer than any test takes.
    const LONG: Duration = Duration::from_secs(60);

    /// An output that shows its mute a moment later is only muted, and one
    /// the device leaves at once isn't taken for turned up by the user.
    #[test]
    fn an_output_that_answers_late_plays_again() {
        let desk = Fake::with(&[("headphones", SPEAKERS)]);
        desk.0.lock().mute_after = 3;
        let mut one = silencer(desk.clone(), LONG, None);
        assert!(one
            .look()
            .unwrap()
            .starts_with(&format!("{THIS} is silent")));
        let muted = Output {
            muted: true,
            ..SPEAKERS
        };
        assert_eq!(desk.get("headphones"), muted);
        one.give_back(None);
        assert_eq!(desk.get("headphones"), SPEAKERS);
    }

    /// Its mute comes after the wait, or never: the volume does it. Both are
    /// taken back, also from an output without a volume.
    #[test]
    fn a_mute_that_comes_after_the_wait_or_never_leaves_nothing_behind() {
        let no_volume = Output {
            has_volume: false,
            ..SPEAKERS
        };
        for before in [SPEAKERS, no_volume] {
            // Whether it has come when the device leaves, and afterwards.
            for (comes, comes_later) in [(true, true), (false, true), (false, false)] {
                let desk = Fake::with(&[("airplay", before)]);
                desk.0.lock().mute_after = usize::MAX;
                let mut one = silencer(desk.clone(), Duration::ZERO, None);
                let what = one.look().unwrap();
                assert_eq!(
                    what.starts_with(&format!("{THIS} is")),
                    before.has_volume,
                    "{what}"
                );
                assert_eq!(desk.get("airplay").volume == 0.0, before.has_volume);
                let land = || {
                    let late = std::mem::take(&mut desk.0.lock().late);
                    for mute in late {
                        desk.change("airplay", |output| output.muted = mute);
                    }
                };
                if comes {
                    land();
                    assert!(desk.get("airplay").muted);
                }
                one.give_back(None);
                if comes_later {
                    land();
                }
                assert_eq!(desk.get("airplay"), before, "{comes} {comes_later}");
            }
        }
    }

    #[test]
    fn the_output_is_silent_only_for_as_long_as_it_should_be() {
        let desk = Fake::with(&[("speakers", SPEAKERS)]);
        let mut one = silencer(desk.clone(), LONG, None);
        assert!(one.look().is_some());
        assert!(desk.get("speakers").muted);
        assert_eq!(one.look(), None);
        one.give_back(None);
        assert_eq!(desk.get("speakers"), SPEAKERS);
    }

    #[test]
    fn an_output_with_only_a_volume_gets_the_same_one_back() {
        let plain = Output {
            has_mute: false,
            ..SPEAKERS
        };
        let desk = Fake::with(&[("dac", plain)]);
        let mut one = silencer(desk.clone(), LONG, None);
        one.look();
        assert_eq!(desk.get("dac").volume, 0.0);
        one.give_back(None);
        assert_eq!(desk.get("dac"), plain);
    }

    #[test]
    fn what_the_user_did_stays() {
        let muted = Output {
            muted: true,
            ..SPEAKERS
        };
        let desk = Fake::with(&[("muted before", muted), ("turned up", SPEAKERS)]);
        let mut one = silencer(desk.clone(), LONG, None);
        one.look();
        desk.play_on("turned up");
        one.look();
        assert!(desk.get("turned up").muted);
        // A volume key takes the mute away: it isn't set again.
        desk.change("turned up", |output| {
            output.muted = false;
            output.volume = 0.7;
        });
        one.look();
        assert!(!desk.get("turned up").muted);
        one.give_back(None);
        assert_eq!(desk.get("muted before"), muted);
        assert_eq!(desk.get("turned up").volume, 0.7);
    }

    #[test]
    fn another_output_is_silenced_and_the_first_one_plays_again() {
        let desk = Fake::with(&[("speakers", SPEAKERS), ("headphones", SPEAKERS)]);
        let mut one = silencer(desk.clone(), LONG, None);
        one.look();
        desk.play_on("headphones");
        one.look();
        assert_eq!(desk.get("speakers"), SPEAKERS);
        assert!(desk.get("headphones").muted);
    }

    #[test]
    fn an_output_without_a_volume_is_left_alone() {
        let hdmi = Output {
            has_mute: false,
            has_volume: false,
            ..SPEAKERS
        };
        let desk = Fake::with(&[("hdmi", hdmi)]);
        let mut one = silencer(desk.clone(), LONG, None);
        assert!(one.look().unwrap().contains("plays too"));
        one.give_back(None);
        assert_eq!(desk.get("hdmi"), hdmi);
    }

    /// A pipe whose other end is the app.
    struct Pipe(Receiver<u8>);

    impl Read for Pipe {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            Ok(self.0.recv().map_or(0, |byte| {
                bytes[0] = byte;
                1
            }))
        }
    }

    const TICK: Duration = Duration::from_millis(1);

    /// A helper for `desk`: what ends it, what it says, and its end.
    fn helper_for(
        desk: &Fake,
        note: Option<Note>,
    ) -> (Sender<Ends>, Receiver<String>, std::thread::JoinHandle<()>) {
        let (tell, ends) = mpsc::channel();
        let (say, said) = mpsc::channel();
        let silencer = silencer(desk.clone(), LONG, note);
        let kept = tell.clone();
        let helper = std::thread::spawn(move || {
            let _kept = kept;
            let say = move |line: &str| say.send(line.to_string()).unwrap();
            keep_quiet(silencer, &ends, say, TICK, LONG);
        });
        (tell, said, helper)
    }

    /// The input's end is all the helper gets to see of a crash.
    #[test]
    fn the_computer_plays_again_when_the_app_is_gone() {
        let desk = Fake::with(&[("headphones", SPEAKERS), ("speakers", SPEAKERS)]);
        let (tell, said, helper) = helper_for(&desk, None);
        let (app, input) = mpsc::channel();
        follow(Pipe(input), tell);
        assert!(said.recv().unwrap().contains("silent"));
        assert!(desk.get("headphones").muted);
        // Headphones that are gone get their sound back when they return.
        let gone = {
            let mut desk = desk.0.lock();
            desk.current = Some("speakers".into());
            desk.outputs.remove("headphones").unwrap()
        };
        assert!(said.recv().unwrap().contains("silent"));
        drop(app);
        assert_eq!(said.recv().unwrap(), DONE);
        assert_eq!(desk.get("speakers"), SPEAKERS);
        desk.0.lock().outputs.insert("headphones".into(), gone);
        helper.join().unwrap();
        assert_eq!(desk.get("headphones"), SPEAKERS);
    }

    /// Signing out, shutting down, or an installer that needs the file.
    #[test]
    fn the_computer_plays_again_before_windows_ends_the_helper() {
        let desk = Fake::with(&[("speakers", SPEAKERS)]);
        let (tell, said, helper) = helper_for(&desk, None);
        assert!(said.recv().unwrap().contains("silent"));
        let (answer, answered) = mpsc::channel();
        tell.send(Ends::Now(answer)).unwrap();
        answered.recv().unwrap();
        assert_eq!(desk.get("speakers"), SPEAKERS);
        helper.join().unwrap();
    }

    #[test]
    fn a_mute_the_user_set_meanwhile_stays() {
        let folder = Folder::new("meanwhile");
        let desk = Fake::with(&[("speakers", SPEAKERS)]);
        let mut one = silencer(desk.clone(), LONG, folder.note(1));
        one.look();
        for muted in [false, true] {
            desk.change("speakers", |output| output.muted = muted);
            assert_eq!(one.look(), None);
        }
        one.give_back(None);
        assert!(desk.get("speakers").muted);
    }

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("eternal-quiet-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn note(&self, owner: u32) -> Option<Note> {
            let sign_in = self.0.join("sign-in");
            Some(Note {
                file: self.0.join("note.json"),
                owner,
                at_sign_in: Box::new(move |on| {
                    let _ = if on {
                        std::fs::write(&sign_in, "")
                    } else {
                        std::fs::remove_file(&sign_in)
                    };
                }),
            })
        }
        fn is_empty(&self) -> bool {
            std::fs::read_dir(&self.0).unwrap().next().is_none()
        }
        /// As if so much time had passed.
        fn later(&self, by: Duration) {
            let note = self.note(0).unwrap();
            let Noted { owner, mut outputs } = note.read().unwrap().unwrap();
            for ours in &mut outputs {
                ours.since -= by.as_secs();
            }
            assert!(self.note(owner).unwrap().write(&outputs));
        }
        /// The next start of the app, or the next sign-in.
        fn start(&self, desk: &Fake) {
            let (_tell, ends) = mpsc::channel();
            let next = silencer(desk.clone(), LONG, self.note(2));
            let_play(next, &ends, TICK, Duration::from_millis(20));
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Everything ended at once, as in a power cut. Only what was taken then
    /// is given back, and only if nobody else turned it up since.
    #[test]
    fn the_next_start_gives_back_what_a_power_cut_left_silent() {
        for turned_up in [false, true] {
            let folder = Folder::new("power-cut");
            let muted = Output {
                muted: true,
                ..SPEAKERS
            };
            let desk = Fake::with(&[("speakers", SPEAKERS), ("the user's", muted)]);
            silencer(desk.clone(), LONG, folder.note(1)).look();
            assert!(desk.get("speakers").muted);
            assert!(folder.0.join("sign-in").exists());

            desk.change("speakers", |output| {
                output.muted = !turned_up;
                output.volume = 0.7;
            });
            folder.start(&desk);
            let speakers = desk.get("speakers");
            assert_eq!((speakers.muted, speakers.volume), (false, 0.7));
            assert!(desk.get("the user's").muted);
            folder.later(WRITTEN_WITHIN);
            folder.start(&desk);
            assert!(folder.is_empty());
        }
    }

    const MUTED: Output = Output {
        muted: true,
        ..SPEAKERS
    };

    /// Windows had not written down yet that the output plays again.
    #[test]
    fn a_power_cut_right_after_the_sound_came_back_leaves_nothing_silent() {
        for by_the_user in [false, true] {
            let folder = Folder::new("written");
            let desk = Fake::with(&[("speakers", SPEAKERS)]);
            let mut one = silencer(desk.clone(), LONG, folder.note(1));
            one.look();
            if by_the_user {
                desk.change("speakers", |output| output.muted = false);
                one.look();
            } else {
                one.give_back(None);
            }
            assert_eq!(desk.get("speakers"), SPEAKERS);
            drop(one);
            desk.change("speakers", |output| *output = MUTED);
            folder.start(&desk);
            assert_eq!(desk.get("speakers"), SPEAKERS);
        }
    }

    /// The device left and is back at once: the first helper sees the second
    /// one's mute, and neither it nor its end touches what that noted.
    #[test]
    fn an_earlier_helper_leaves_the_note_of_a_later_one_alone() {
        let folder = Folder::new("both");
        let desk = Fake::with(&[("speakers", SPEAKERS)]);
        let mut first = silencer(desk.clone(), LONG, folder.note(1));
        first.look();
        first.give_back(None);
        silencer(desk.clone(), LONG, folder.note(2)).look();
        first.forget_the_users();
        first.give_back(None);
        first.forget_what_plays();
        assert!(desk.get("speakers").muted);
        folder.start(&desk);
        assert_eq!(desk.get("speakers"), SPEAKERS);
    }

    /// Also while it is still noted.
    #[test]
    fn a_mute_the_user_sets_after_the_sound_came_back_stays() {
        let folder = Folder::new("after");
        let desk = Fake::with(&[("speakers", SPEAKERS)]);
        let mut one = silencer(desk.clone(), LONG, folder.note(1));
        one.look();
        one.give_back(None);
        desk.change("speakers", |output| *output = MUTED);
        one.forget_the_users();
        one.give_back(None);
        assert!(folder.is_empty());
        folder.start(&desk);
        assert_eq!(desk.get("speakers"), MUTED);
    }

    #[test]
    fn nothing_is_muted_that_cannot_be_noted() {
        let folder = Folder::new("no-note");
        let mut note = folder.note(1).unwrap();
        note.file = folder.0.join("missing").join("note.json");
        let desk = Fake::with(&[("speakers", SPEAKERS)]);
        let mut one = silencer(desk.clone(), LONG, Some(note));
        assert!(one.look().unwrap().contains("plays too"));
        assert_eq!(one.look(), None);
        assert_eq!(desk.get("speakers"), SPEAKERS);
        assert!(folder.is_empty());
    }

    /// Windows' sound service can be busy or start again just then.
    #[test]
    fn an_output_that_refuses_to_play_is_asked_again() {
        let folder = Folder::new("refuses");
        let desk = Fake::with(&[("speakers", SPEAKERS)]);
        let mut one = silencer(desk.clone(), Duration::ZERO, folder.note(1));
        one.look();
        desk.0.lock().refuses = 3;
        one.give_back(None);
        assert!(desk.get("speakers").muted);
        assert!(!folder.is_empty());
        let (_tell, ends) = mpsc::channel();
        let_play(one, &ends, TICK, Duration::from_millis(200));
        assert_eq!(desk.get("speakers"), SPEAKERS);
    }

    /// The sound service starts again, or the output leaves just then.
    #[test]
    fn an_output_that_does_not_say_whether_it_is_silent_is_still_ours() {
        for noted in [true, false] {
            for readings in 1..6 {
                let folder = Folder::new("deaf");
                let desk = Fake::with(&[("speakers", SPEAKERS)]);
                let mut one = silencer(desk.clone(), LONG, folder.note(1).filter(|_| noted));
                one.look();
                desk.0.lock().deaf = readings;
                for _ in 0..8 {
                    one.look();
                }
                assert!(desk.get("speakers").muted);
                desk.0.lock().deaf = readings;
                for _ in 0..8 {
                    one.forget_the_users();
                    one.give_back(None);
                }
                assert_eq!(desk.get("speakers"), SPEAKERS, "{noted} {readings}");
            }
        }
    }

    /// Windows wrote it down as muted, and at the next start its sound
    /// service doesn't say so yet.
    #[test]
    fn a_power_cut_and_then_a_late_sound_service_leave_nothing_silent() {
        let folder = Folder::new("cut-late");
        let desk = Fake::with(&[("speakers", SPEAKERS)]);
        let mut one = silencer(desk.clone(), Duration::ZERO, folder.note(1));
        one.look();
        one.give_back(None);
        drop(one);
        folder.later(2 * WRITTEN_WITHIN);
        desk.change("speakers", |output| *output = MUTED);
        desk.0.lock().deaf = usize::MAX;
        let mut next = silencer(desk.clone(), Duration::ZERO, folder.note(2));
        next.forget_the_users();
        next.give_back(None);
        desk.0.lock().deaf = 0;
        next.forget_the_users();
        next.give_back(None);
        assert_eq!(desk.get("speakers"), SPEAKERS);
    }

    /// Longer than an output is asked that refuses.
    #[test]
    fn a_sound_service_that_comes_up_late_gives_the_sound_back() {
        for starts in [false, true] {
            let folder = Folder::new("late");
            let desk = Fake::with(&[("speakers", SPEAKERS)]);
            let mut one = silencer(desk.clone(), Duration::ZERO, folder.note(1));
            one.look();
            // It answers nothing and does nothing.
            (desk.0.lock().deaf, desk.0.lock().refuses) = (usize::MAX, usize::MAX);
            if starts {
                one = silencer(desk.clone(), Duration::ZERO, folder.note(2));
            }
            for _ in 0..3 * TRIES {
                one.forget_the_users();
                one.give_back(None);
            }
            assert!(!folder.is_empty());
            (desk.0.lock().deaf, desk.0.lock().refuses) = (0, 0);
            one.forget_the_users();
            one.give_back(None);
            assert_eq!(desk.get("speakers"), SPEAKERS, "{starts}");
        }
    }

    #[test]
    fn a_mute_that_could_not_be_read_at_first_is_the_users() {
        let folder = Folder::new("unknown");
        let desk = Fake::with(&[("speakers", MUTED)]);
        desk.0.lock().deaf = 3;
        let mut one = silencer(desk.clone(), LONG, folder.note(1));
        let said: Vec<_> = (0..6).filter_map(|_| one.look()).collect();
        assert!(said[0].contains("silent already"), "{said:?}");
        one.give_back(None);
        assert_eq!(desk.get("speakers"), MUTED);
    }

    /// The only word about what is silent: it stays until it can be read.
    #[test]
    fn a_note_that_cannot_be_read_is_not_an_empty_one() {
        let folder = Folder::new("unreadable");
        let desk = Fake::with(&[("speakers", SPEAKERS)]);
        let mut one = silencer(desk.clone(), LONG, folder.note(1));
        one.look();
        let note = folder.note(2).unwrap();
        let text = std::fs::read(&note.file).unwrap();
        std::fs::write(&note.file, [0xff; 9]).unwrap();
        assert!(!note.is_taken());
        assert!(Silencer::new(desk.clone(), LONG, folder.note(2)).is_err());
        assert_eq!(std::fs::read(&note.file).unwrap(), [0xff; 9]);
        assert!(folder.0.join("sign-in").exists());
        assert!(desk.get("speakers").muted);
        std::fs::write(&note.file, text).unwrap();
        folder.start(&desk);
        assert_eq!(desk.get("speakers"), SPEAKERS);
    }

    /// Somebody else mutes it again each time: that one's, in the end.
    #[test]
    fn an_output_that_is_muted_again_and_again_is_let_go() {
        let folder = Folder::new("again");
        let desk = Fake::with(&[("speakers", SPEAKERS)]);
        let mut one = silencer(desk.clone(), Duration::ZERO, folder.note(1));
        one.look();
        desk.0.lock().stays_muted = true;
        for _ in 0..=TRIES + 2 {
            one.give_back(None);
        }
        one.forget_the_users();
        assert!(folder.is_empty());
    }

    /// Taken along in a bag, and the PC was off meanwhile.
    #[test]
    fn headphones_get_their_sound_back_days_later() {
        let folder = Folder::new("days");
        let desk = Fake::with(&[("headphones", SPEAKERS)]);
        silencer(desk.clone(), LONG, folder.note(1)).look();
        let gone = desk.0.lock().outputs.remove("headphones").unwrap();
        folder.later(AWAY / 2);
        folder.start(&desk);
        assert!(folder.0.join("sign-in").exists());
        desk.0.lock().outputs.insert("headphones".into(), gone);
        folder.start(&desk);
        assert_eq!(desk.get("headphones"), SPEAKERS);

        // Sold: nobody waits for them for ever.
        silencer(desk.clone(), LONG, folder.note(1)).look();
        desk.0.lock().outputs.remove("headphones");
        folder.later(AWAY);
        folder.start(&desk);
        assert!(folder.is_empty());
    }

    #[test]
    fn the_uninstaller_leaves_nothing_silent_and_nothing_for_the_next_sign_in() {
        let folder = Folder::new("uninstall");
        let desk = Fake::with(&[("speakers", SPEAKERS), ("the user's", MUTED)]);
        silencer(desk.clone(), LONG, folder.note(1)).look();
        assert!(silencer(desk.clone(), LONG, folder.note(2)).finish(LONG));
        assert_eq!(desk.get("speakers"), SPEAKERS);
        assert_eq!(desk.get("the user's"), MUTED);
        assert!(folder.is_empty());
    }

    /// Headphones that left muted, and the next connection before they are
    /// back: one helper has them, and it is the later one.
    #[test]
    fn a_later_helper_takes_over_what_is_still_away() {
        let folder = Folder::new("later");
        let desk = Fake::with(&[("headphones", SPEAKERS), ("speakers", SPEAKERS)]);
        let (tell, said, first) = helper_for(&desk, folder.note(1));
        assert!(said.recv().unwrap().contains("silent"));
        let gone = {
            let mut desk = desk.0.lock();
            desk.current = Some("speakers".into());
            desk.outputs.remove("headphones").unwrap()
        };
        assert!(said.recv().unwrap().contains("silent"));
        tell.send(Ends::App).unwrap();
        assert_eq!(said.recv().unwrap(), DONE);

        let (tell, said, second) = helper_for(&desk, folder.note(2));
        assert!(said.recv().unwrap().contains("silent"));
        first.join().unwrap();
        // Back in use while the sound is on the device: still silent.
        desk.0.lock().outputs.insert("headphones".into(), gone);
        desk.play_on("headphones");
        assert!(said.recv().unwrap().contains("silent"));
        assert!(desk.get("headphones").muted);
        let (answer, answered) = mpsc::channel();
        tell.send(Ends::Now(answer)).unwrap();
        answered.recv().unwrap();
        assert!(folder.is_empty());
        second.join().unwrap();
        assert_eq!(desk.get("headphones"), SPEAKERS);
        assert_eq!(desk.get("speakers"), SPEAKERS);
    }
}
