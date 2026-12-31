//! What a device-only route changed on the sound server, noted on the disk.
//!
//! The helper notes its route before it asks for the output (requested),
//! once the server has loaded it (acknowledged), and before it makes that
//! output the default (moved). So whoever outlives it can undo exactly that:
//! the helper itself at EOF, the host when the helper dies, and the next
//! start when both were ended at once. A load that was never answered is
//! unresolved: the server may still finish it, so its note stays a while.
//! Only a module loaded with the route's own random sink name is ever
//! unloaded, found and unloaded over one connection. The default is read
//! last before each switch and goes back only while it is still the route's
//! output, so a speaker picked meanwhile stays. A route whose helper still
//! runs is that helper's. The helper asks the server everything itself (see
//! `pulse`), so once it has ended, nothing it asked for is still on its way.
//! What can't be read is no answer: the note stays for the next try.
use super::{pulse::Pulse, AudioResult};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FOLDER: &str = "linux-audio-routes";
const PREFIX: &str = "eternal_monitor_";
/// A note from another sound server, such as another session's, is left to
/// that server's next start, and forgotten after this long.
const FOREIGN_FOR: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long the start keeps trying while the sound server comes up or a
/// helper finishes its own cleanup. Longer than [`LOADS_WITHIN`].
const TRY_FOR: Duration = Duration::from_secs(120);
/// How long a load the server never answered may still finish. Until then,
/// a requested output that is not loaded may still come.
const LOADS_WITHIN: Duration = Duration::from_secs(60);

/// Only one give-back at a time in this process.
static ONE_AT_A_TIME: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// The output of a route: `eternal_monitor_<helper pid>_<8 hex digits>`.
pub(super) fn is_route_sink(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .and_then(|rest| rest.split_once('_'))
        .is_some_and(|(pid, nonce)| {
            !pid.is_empty()
                && pid.bytes().all(|b| b.is_ascii_digit())
                && nonce.len() == 8
                && nonce.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// A process, told apart from a later one that gets its number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Owner {
    boot: String,
    pid: u32,
    start: u64,
}

impl Owner {
    pub fn this_process() -> Option<Self> {
        let pid = std::process::id();
        Some(Self {
            boot: boot_id()?,
            pid,
            start: started(pid)?,
        })
    }

    /// Still running. An ended process that nobody has waited for is not.
    pub fn alive(&self) -> bool {
        boot_id().as_deref() == Some(self.boot.as_str()) && started(self.pid) == Some(self.start)
    }
}

fn boot_id() -> Option<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(id.trim().to_owned()).filter(|id| !id.is_empty())
}

fn started(pid: u32) -> Option<u64> {
    start_in(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// When a process started, from its `/proc/<pid>/stat`, unless it has ended.
fn start_in(stat: &str) -> Option<u64> {
    // The name in parentheses can hold spaces and parentheses itself.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    if matches!(fields.next()?, "Z" | "X" | "x") {
        return None;
    }
    // Field 22; the state was field 3.
    fields.nth(18)?.parse().ok()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// One route, as its helper left it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Note {
    pub sink: String,
    /// The default output before the route.
    pub original: String,
    /// The sound server, as [`Server::name`] gives it.
    pub server: String,
    /// The helper, which undoes the route itself while it runs.
    pub owner: Owner,
    /// The server acknowledged the load. Until then it may load the output
    /// later.
    #[serde(default)]
    pub loaded: bool,
    /// The route's output is, or is about to be, the default.
    pub moved: bool,
    /// When this was written, in seconds since 1970.
    pub written: u64,
}

/// The notes of this settings folder, one file per route.
pub(super) struct Notes(PathBuf);

impl Notes {
    pub fn here() -> AudioResult<Self> {
        let dir = crate::settings::app_data_dir().ok_or("No folder for settings")?;
        Ok(Self(dir.join(FOLDER)))
    }

    #[cfg(test)]
    fn at(dir: PathBuf) -> Self {
        Self(dir)
    }

    fn path(&self, sink: &str) -> PathBuf {
        self.0.join(format!("{sink}.json"))
    }

    /// Atomically and durably, before what it notes is done.
    pub fn write(&self, note: &mut Note) -> AudioResult<()> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.0)?;
        note.written = now();
        crate::settings::replace_file(&self.path(&note.sink), &serde_json::to_string(note)?)?;
        Ok(())
    }

    pub fn remove(&self, sink: &str) {
        if let Err(error) = std::fs::remove_file(self.path(sink)) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, sink, "Could not remove the note of an audio route");
            }
        }
    }

    /// Only this user's own files, each named for the route it notes.
    pub fn all(&self) -> Vec<Note> {
        use std::os::unix::fs::MetadataExt;
        let Ok(entries) = std::fs::read_dir(&self.0) else {
            return Vec::new();
        };
        // SAFETY: no arguments, cannot fail.
        let me = unsafe { libc::geteuid() };
        entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let sink = name.strip_suffix(".json").filter(|s| is_route_sink(s))?;
                let meta = entry.metadata().ok()?;
                if !meta.is_file() || meta.uid() != me {
                    return None;
                }
                let note: Note = serde_json::from_slice(&std::fs::read(entry.path()).ok()?)
                    .inspect_err(
                        |error| tracing::warn!(%error, %name, "Unreadable audio route note"),
                    )
                    .ok()?;
                (note.sink == sink).then_some(note)
            })
            .collect()
    }
}

/// The sound server, over one connection. Every error means "unknown",
/// never "no".
pub(super) trait Server {
    /// Which server this is, the same across its restarts.
    fn name(&self) -> AudioResult<String>;
    /// `pactl list short modules`
    fn modules(&self) -> AudioResult<String>;
    /// `None` if there is no default output.
    fn default_sink(&self) -> AudioResult<Option<String>>;
    fn has_sink(&self, sink: &str) -> AudioResult<bool>;
    fn set_default(&self, sink: &str) -> AudioResult<()>;
    fn unload(&self, module: u32) -> AudioResult<()>;
}

impl<T: Server> Server for &T {
    fn name(&self) -> AudioResult<String> {
        (**self).name()
    }
    fn modules(&self) -> AudioResult<String> {
        (**self).modules()
    }
    fn default_sink(&self) -> AudioResult<Option<String>> {
        (**self).default_sink()
    }
    fn has_sink(&self, sink: &str) -> AudioResult<bool> {
        (**self).has_sink(sink)
    }
    fn set_default(&self, sink: &str) -> AudioResult<()> {
        (**self).set_default(sink)
    }
    fn unload(&self, module: u32) -> AudioResult<()> {
        (**self).unload(module)
    }
}

/// `unix:/run/user/1000/pulse/native` and `/run/user/1000/pulse/native` are
/// one server.
pub(super) fn server_name(text: &str) -> String {
    let text = text.trim();
    text.strip_prefix("unix:").unwrap_or(text).to_owned()
}

/// The modules that loaded this route's output. Its random name, not a
/// module number a restarted server may give another module, says so.
fn modules_of(list: &str, sink: &str) -> Vec<u32> {
    let wanted = format!("sink_name={sink}");
    list.lines()
        .filter_map(|line| {
            let mut columns = line.split('\t');
            let id = columns.next()?.trim().parse().ok()?;
            (columns.next()? == "module-null-sink"
                && columns.next()?.split_whitespace().any(|arg| arg == wanted))
            .then_some(id)
        })
        .collect()
}

/// Whether the route's output is still loaded. `None`: unknown.
#[cfg(test)]
pub(super) fn loaded(server: &impl Server, sink: &str) -> Option<bool> {
    Some(!modules_of(&server.modules().ok()?, sink).is_empty())
}

// PipeWire removes its fallback sink as the first real output appears.
// During that handoff there may briefly be no published default at all.
// Never retry over a different, valid choice made by the user.
fn wait_for_default(server: &impl Server, until: Instant) -> AudioResult<String> {
    loop {
        match server.default_sink() {
            Ok(Some(sink)) => return Ok(sink),
            Ok(None) | Err(_) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(40));
            }
            Ok(None) => return Err("No default audio output".into()),
            Err(error) => return Err(error),
        }
    }
}

fn still_former(note: &Note, current: &str) -> AudioResult<()> {
    if current != note.original && current != note.sink {
        return Err("The audio output changed during setup".into());
    }
    Ok(())
}

/// Makes the route's output the default, noted first so that whoever
/// outlives the helper can undo it. The default is read again once the note
/// is on the disk, right before the switch, so an output picked meanwhile
/// stays.
pub(super) fn make_default<S: Server>(
    server: &impl Server,
    notes: &Notes,
    note: &mut Note,
    connect: impl FnOnce() -> AudioResult<S>,
) -> AudioResult<()> {
    still_former(
        note,
        &wait_for_default(server, Instant::now() + Duration::from_secs(2))?,
    )?;
    note.moved = true;
    notes.write(note)?;
    still_former(
        note,
        &server.default_sink()?.ok_or("No default audio output")?,
    )?;
    server.set_default(&note.sink)?;
    // PipeWire-Pulse can acknowledge the command before WirePlumber
    // publishes its new default. Do not issue a second command over a
    // choice the user made in that interval.
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        let active = wait_for_default(server, until)?;
        if active == note.sink {
            return Ok(());
        }
        still_former(note, &active)?;
        if Instant::now() >= until {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    // PipeWire-Pulse 1.0 can keep reporting the former speaker on the
    // connection that made the switch. Check what a new client actually
    // gets before undoing a working route. Never write on this connection.
    check_published_default(&connect()?, note)
}

fn check_published_default(fresh: &impl Server, note: &Note) -> AudioResult<()> {
    if fresh.name()? != note.server {
        return Err("The audio server changed during setup".into());
    }
    match fresh.default_sink()?.as_deref() {
        Some(sink) if sink == note.sink => Ok(()),
        Some(sink) if sink != note.original => Err("The audio output changed during setup".into()),
        Some(_) => Err("The audio server accepted the switch but kept the former output".into()),
        None => Err("No default audio output".into()),
    }
}

/// Undoes a route whose helper no longer runs, or which the helper ends.
/// Ok once nothing of it is left.
pub(super) fn release(server: &impl Server, note: &Note) -> AudioResult<()> {
    let modules = modules_of(&server.modules()?, &note.sink);
    if modules.is_empty()
        && !note.loaded
        && now().saturating_sub(note.written) < LOADS_WITHIN.as_secs()
    {
        // Unresolved: only ever unload it by its own name, once it is there.
        return Err("The device's audio output may still be loading".into());
    }
    if note.moved {
        // A server restart may publish the default after its modules. Keep
        // the note until that choice is known. Restore only a stable default
        // across the speaker check on this same connection.
        let before = server
            .default_sink()?
            .ok_or("No default audio output yet")?;
        let there = server.has_sink(&note.original)?;
        let back = match server.default_sink()?.as_deref() {
            Some(current) if current != before => false,
            Some(current) if current == note.sink => true,
            // The output went with a restart of the server, which may still
            // keep it as the chosen default. The same choice in its place.
            // Any other is the user's or the server's, and stays.
            Some(current) => modules.is_empty() && current == note.original,
            // Right after a restart there may be no default yet. Whether the
            // PC's own output comes back is not known: try again later.
            None => return Err("No default audio output yet".into()),
        };
        if back && there {
            server.set_default(&note.original)?;
        } else if back {
            // Never guess another: once the output goes, the server picks.
            tracing::info!(original = %note.original, "The PC's former output is gone");
        }
    }
    for module in modules {
        server.unload(module)?;
    }
    if !modules_of(&server.modules()?, &note.sink).is_empty() {
        return Err("The device's audio output is still loaded".into());
    }
    Ok(())
}

/// Gives back every route whose helper has ended, all over one connection
/// that `connect` makes only if there is one. How many are still to do,
/// because their helper runs or the server didn't answer.
pub(super) fn give_back_stale<S: Server>(
    notes: &Notes,
    connect: impl FnOnce() -> AudioResult<S>,
) -> usize {
    let _alone = ONE_AT_A_TIME.lock();
    // An ended helper's connection has closed with it: nothing it asked for
    // can still come.
    let (live, ended): (Vec<_>, Vec<_>) = notes.all().into_iter().partition(|n| n.owner.alive());
    if ended.is_empty() {
        return live.len();
    }
    let server = match connect() {
        Ok(server) => server,
        Err(error) => {
            tracing::debug!(%error, "No audio server to give the PC's output back yet");
            return live.len() + ended.len();
        }
    };
    let here = server.name().ok();
    let mut left = live.len();
    for note in ended {
        let Some(here) = &here else {
            left += 1;
            continue;
        };
        if *here != note.server {
            if now().saturating_sub(note.written) > FOREIGN_FOR.as_secs() {
                notes.remove(&note.sink);
            }
            continue;
        }
        match release(&server, &note) {
            Ok(()) => {
                tracing::info!(
                    output = %note.sink,
                    original = %note.original,
                    "Gave back the PC's audio output after the audio helper ended"
                );
                notes.remove(&note.sink);
            }
            Err(error) => {
                tracing::warn!(%error, output = %note.sink, "Could not give back the PC's audio output yet");
                left += 1;
            }
        }
    }
    left
}

/// [`give_back_stale`] on the sound server.
pub(super) fn give_back(notes: &Notes) -> usize {
    give_back_stale(notes, Pulse::connect)
}

/// At start: undoes what a host and helper that were ended at once left,
/// on its own thread, trying again while the sound server starts.
pub fn give_back_outputs() {
    let Ok(notes) = Notes::here() else {
        return;
    };
    if notes.all().is_empty() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("audio-give-back".into())
        .spawn(move || {
            let until = Instant::now() + TRY_FOR;
            let mut wait = Duration::from_secs(1);
            loop {
                let left = give_back(&notes);
                if left == 0 {
                    return;
                }
                if Instant::now() + wait > until {
                    tracing::warn!(
                        left,
                        "Audio outputs are left for the next start to give back"
                    );
                    return;
                }
                std::thread::sleep(wait);
                wait = (wait * 2).min(Duration::from_secs(15));
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "Could not give back the PC's audio output");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn only_a_route_names_its_output_so() {
        assert!(is_route_sink("eternal_monitor_4242_0a1b2c3d"));
        for other in [
            "eternal_monitor_4242_0a1b2c3",
            "eternal_monitor__0a1b2c3d",
            "eternal_monitor_42x_0a1b2c3d",
            "eternal_monitor_4242_0a1b2c3g",
            "alsa_output.pci-0000_00_1f.3.analog-stereo",
            "eternal_monitor_4242_0a1b2c3d/../x",
        ] {
            assert!(!is_route_sink(other), "{other}");
        }
    }

    #[test]
    fn a_process_start_is_read_past_any_name() {
        let tail = "S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 987654 20 21";
        assert_eq!(
            start_in(&format!("42 (eternal-host) {tail}")),
            Some(987_654)
        );
        assert_eq!(start_in(&format!("42 (a) b (c)) {tail}")), Some(987_654));
        assert_eq!(
            start_in(&format!("42 (x) {}", tail.replacen('S', "Z", 1))),
            None
        );
        assert_eq!(start_in("42 (x) S 1 2"), None);
    }

    #[test]
    fn this_process_is_alive_and_an_older_one_with_its_number_is_not() {
        let me = Owner::this_process().unwrap();
        assert!(me.alive());
        let reused = Owner {
            start: me.start.wrapping_sub(1),
            ..me.clone()
        };
        assert!(!reused.alive());
        let other_boot = Owner {
            boot: "another boot".into(),
            ..me
        };
        assert!(!other_boot.alive());
    }

    #[test]
    fn a_route_is_known_by_its_name_not_its_module_number() {
        let list = "7\tmodule-null-sink\tsink_name=eternal_monitor_9_0000abcd rate=48000\t-\n\
                    8\tmodule-null-sink\tsink_name=eternal_monitor_9_0000abcd2\t-\n\
                    9\tmodule-loopback\tsink=eternal_monitor_9_0000abcd\t-\n\
                    10\tmodule-null-sink\tsink_properties=x sink_name=eternal_monitor_9_0000abcd\t-";
        assert_eq!(modules_of(list, "eternal_monitor_9_0000abcd"), [7, 10]);
        assert!(modules_of(list, "eternal_monitor_9_ffffffff").is_empty());
        assert_eq!(
            server_name(" unix:/run/user/1/pulse/native"),
            "/run/user/1/pulse/native"
        );
        assert_eq!(
            server_name("/run/user/1/pulse/native"),
            "/run/user/1/pulse/native"
        );
    }

    /// A sound server in memory. While `down`, every call fails.
    #[derive(Default)]
    struct Fake {
        modules: RefCell<Vec<(u32, String, String)>>,
        sinks: RefCell<Vec<String>>,
        default: RefCell<Option<String>>,
        down: std::cell::Cell<bool>,
        log: RefCell<Vec<String>>,
        /// Once the named call has answered, the user picks this output.
        pick_after: RefCell<Option<(&'static str, String)>>,
    }

    const OURS: &str = "eternal_monitor_77_00c0ffee";
    const LIVE: &str = "eternal_monitor_78_0badf00d";

    impl Fake {
        fn with(default: &str, sinks: &[&str], routes: &[(u32, &str)]) -> Self {
            let fake = Self::default();
            *fake.default.borrow_mut() = Some(default.into());
            fake.sinks
                .borrow_mut()
                .extend(sinks.iter().map(|s| s.to_string()));
            for &(id, sink) in routes {
                fake.load(id, sink);
            }
            fake
        }

        fn load(&self, id: u32, sink: &str) {
            self.modules.borrow_mut().push((
                id,
                "module-null-sink".into(),
                format!("sink_name={sink} rate=48000"),
            ));
            self.sinks.borrow_mut().push(sink.into());
        }

        fn check(&self) -> AudioResult<()> {
            if self.down.get() {
                return Err("Connection refused".into());
            }
            Ok(())
        }

        fn chosen(&self) -> Option<String> {
            self.default.borrow().clone()
        }

        fn answered(&self, call: &str) {
            let mut pick = self.pick_after.borrow_mut();
            if pick.as_ref().is_some_and(|(after, _)| *after == call) {
                *self.default.borrow_mut() = pick.take().map(|(_, output)| output);
            }
        }
    }

    impl Server for Fake {
        fn name(&self) -> AudioResult<String> {
            self.check()?;
            Ok("/run/user/1/pulse/native".into())
        }
        fn modules(&self) -> AudioResult<String> {
            self.check()?;
            Ok(self
                .modules
                .borrow()
                .iter()
                .map(|(id, name, args)| format!("{id}\t{name}\t{args}\t-\n"))
                .collect())
        }
        fn default_sink(&self) -> AudioResult<Option<String>> {
            self.check()?;
            let chosen = self.chosen();
            self.answered("default_sink");
            Ok(chosen)
        }
        fn has_sink(&self, sink: &str) -> AudioResult<bool> {
            self.check()?;
            let has = self.sinks.borrow().iter().any(|s| s == sink);
            self.answered("has_sink");
            Ok(has)
        }
        fn set_default(&self, sink: &str) -> AudioResult<()> {
            self.check()?;
            self.log.borrow_mut().push(format!("default {sink}"));
            *self.default.borrow_mut() = Some(sink.into());
            self.answered("set_default");
            Ok(())
        }
        fn unload(&self, module: u32) -> AudioResult<()> {
            self.check()?;
            self.log.borrow_mut().push(format!("unload {module}"));
            let mut modules = self.modules.borrow_mut();
            let at = modules.iter().position(|m| m.0 == module).unwrap();
            let (_, _, args) = modules.remove(at);
            let sink = args.split_whitespace().next().unwrap();
            let sink = sink.strip_prefix("sink_name=").unwrap();
            self.sinks.borrow_mut().retain(|s| s != sink);
            if self.chosen().as_deref() == Some(sink) {
                // What the server picks is up to it.
                *self.default.borrow_mut() = self.sinks.borrow().first().cloned();
            }
            Ok(())
        }
    }

    fn dead_owner() -> Owner {
        let me = Owner::this_process().unwrap();
        Owner {
            start: me.start.wrapping_add(1),
            ..me
        }
    }

    fn note(sink: &str, moved: bool) -> Note {
        Note {
            sink: sink.into(),
            original: "speaker".into(),
            server: "/run/user/1/pulse/native".into(),
            owner: dead_owner(),
            loaded: true,
            moved,
            written: 0,
        }
    }

    #[test]
    fn the_speaker_comes_back_before_the_route_goes() {
        let server = Fake::with(OURS, &["speaker"], &[(31, OURS)]);
        release(&server, &note(OURS, true)).unwrap();
        assert_eq!(*server.log.borrow(), ["default speaker", "unload 31"]);
        assert_eq!(server.chosen().as_deref(), Some("speaker"));
    }

    #[test]
    fn a_speaker_picked_by_hand_stays() {
        let server = Fake::with("headphones", &["speaker", "headphones"], &[(31, OURS)]);
        release(&server, &note(OURS, true)).unwrap();
        assert_eq!(*server.log.borrow(), ["unload 31"]);
        assert_eq!(server.chosen().as_deref(), Some("headphones"));
    }

    #[test]
    fn no_output_is_guessed_for_a_speaker_that_left() {
        let server = Fake::with(OURS, &["headphones"], &[(31, OURS)]);
        release(&server, &note(OURS, true)).unwrap();
        assert_eq!(*server.log.borrow(), ["unload 31"]);
    }

    #[test]
    fn a_route_never_made_the_default_leaves_the_default_alone() {
        let server = Fake::with(OURS, &["speaker"], &[(31, OURS)]);
        release(&server, &note(OURS, false)).unwrap();
        assert_eq!(*server.log.borrow(), ["unload 31"]);
    }

    #[test]
    fn a_reused_module_number_and_a_live_route_are_left_alone() {
        // After a restart, 31 is another module, and another route is live.
        let server = Fake::with("speaker", &["speaker"], &[(31, LIVE)]);
        release(&server, &note(OURS, false)).unwrap();
        assert!(server.log.borrow().is_empty());
        assert_eq!(server.modules.borrow().len(), 1);
    }

    #[test]
    fn after_a_server_restart_the_same_speaker_is_chosen_again_and_no_other() {
        // The server may still keep the gone output as its chosen default.
        let server = Fake::with("speaker", &["speaker", "headphones"], &[]);
        release(&server, &note(OURS, true)).unwrap();
        assert_eq!(*server.log.borrow(), ["default speaker"]);
        let server = Fake::with("headphones", &["speaker", "headphones"], &[]);
        release(&server, &note(OURS, true)).unwrap();
        assert!(server.log.borrow().is_empty());
    }

    #[test]
    fn an_unreachable_server_keeps_the_note() {
        let server = Fake::with(OURS, &["speaker"], &[(31, OURS)]);
        server.down.set(true);
        assert!(release(&server, &note(OURS, true)).is_err());
        let dir = tempdir();
        let notes = Notes::at(dir.clone());
        notes.write(&mut note(OURS, true)).unwrap();
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 1);
        assert_eq!(notes.all().len(), 1);
        assert_eq!(
            give_back_stale(&notes, || Err::<&Fake, _>("refused".into())),
            1
        );
        assert_eq!(notes.all().len(), 1);
        server.down.set(false);
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 0);
        assert!(notes.all().is_empty());
        assert_eq!(server.chosen().as_deref(), Some("speaker"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unanswered_load_keeps_its_note_until_it_can_no_longer_come() {
        let dir = tempdir();
        let notes = Notes::at(dir.clone());
        // Another route's output, which is never touched.
        let server = Fake::with("speaker", &["speaker"], &[(31, LIVE)]);
        let mut requested = Note {
            loaded: false,
            ..note(OURS, false)
        };
        notes.write(&mut requested).unwrap();
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 1);
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 1);
        assert!(server.log.borrow().is_empty());
        assert_eq!(notes.all(), [requested.clone()]);
        // The server finishes the load late: a retry unloads it by its name.
        server.load(40, OURS);
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 0);
        assert_eq!(*server.log.borrow(), ["unload 40"]);
        assert!(notes.all().is_empty());
        // One that has had long enough to come is forgotten untouched.
        requested.written = now() - LOADS_WITHIN.as_secs() - 1;
        std::fs::write(notes.path(OURS), serde_json::to_string(&requested).unwrap()).unwrap();
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 0);
        assert!(notes.all().is_empty());
        assert_eq!(*server.log.borrow(), ["unload 40"]);
        assert_eq!(server.modules.borrow().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn with_no_default_yet_after_a_restart_the_note_waits_for_one() {
        let dir = tempdir();
        let notes = Notes::at(dir.clone());
        notes.write(&mut note(OURS, true)).unwrap();
        let server = Fake::with("speaker", &["speaker", "headphones"], &[]);
        *server.default.borrow_mut() = None;
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 1);
        assert_eq!(notes.all().len(), 1);
        assert!(server.log.borrow().is_empty());
        // The speaker comes back as the default: it is chosen again.
        *server.default.borrow_mut() = Some("speaker".into());
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 0);
        assert_eq!(*server.log.borrow(), ["default speaker"]);
        assert!(notes.all().is_empty());
        // Another output comes instead: it stays.
        notes.write(&mut note(OURS, true)).unwrap();
        *server.default.borrow_mut() = Some("headphones".into());
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 0);
        assert_eq!(*server.log.borrow(), ["default speaker"]);
        assert_eq!(server.chosen().as_deref(), Some("headphones"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_running_helpers_route_and_another_servers_are_left_to_them() {
        let server = Fake::with(LIVE, &["speaker"], &[(31, LIVE), (32, OURS)]);
        let dir = tempdir();
        let notes = Notes::at(dir.clone());
        let mut live = Note {
            owner: Owner::this_process().unwrap(),
            ..note(LIVE, true)
        };
        notes.write(&mut live).unwrap();
        let mut foreign = Note {
            server: "/run/user/2/pulse/native".into(),
            ..note(OURS, true)
        };
        notes.write(&mut foreign).unwrap();
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 1);
        assert!(server.log.borrow().is_empty());
        assert_eq!(notes.all().len(), 2);
        // A month later the other server's note is dropped, still untouched.
        foreign.written = now() - 30 * 24 * 3600;
        std::fs::write(
            notes.path(&foreign.sink),
            serde_json::to_string(&foreign).unwrap(),
        )
        .unwrap();
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 1);
        assert!(server.log.borrow().is_empty());
        assert_eq!(notes.all(), [live]);
        // A running helper's route alone asks the server nothing.
        let unasked = || -> AudioResult<&'static Fake> { panic!("connected for a running helper") };
        assert_eq!(give_back_stale(&notes, unasked), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_output_picked_during_the_give_back_stays() {
        let server = Fake::with(OURS, &["speaker", "headphones"], &[(31, OURS)]);
        // A choice made just after the first snapshot is easy to miss.
        *server.pick_after.borrow_mut() = Some(("default_sink", "headphones".into()));
        release(&server, &note(OURS, true)).unwrap();
        assert_eq!(*server.log.borrow(), ["unload 31"]);
        assert_eq!(server.chosen().as_deref(), Some("headphones"));

        let server = Fake::with(OURS, &["speaker", "headphones"], &[(31, OURS)]);
        // Or as the server checks whether the speaker is still there.
        *server.pick_after.borrow_mut() = Some(("has_sink", "headphones".into()));
        release(&server, &note(OURS, true)).unwrap();
        assert_eq!(*server.log.borrow(), ["unload 31"]);
        assert_eq!(server.chosen().as_deref(), Some("headphones"));
    }

    #[test]
    fn the_route_becomes_the_default_only_from_the_former_output() {
        let dir = tempdir();
        let notes = Notes::at(dir.clone());
        let server = Fake::with("speaker", &["speaker"], &[(31, OURS)]);
        let mut moved = note(OURS, false);
        make_default(&server, &notes, &mut moved, || Ok(&server)).unwrap();
        assert_eq!(*server.log.borrow(), [format!("default {OURS}")]);
        assert!(notes.all()[0].moved, "noted before the switch");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_stale_connection_can_check_the_switch_without_repeating_it() {
        let dir = tempdir();
        let notes = Notes::at(dir.clone());
        let server = Fake::with("speaker", &["speaker"], &[(31, OURS)]);
        // The original connection still reports the former speaker even
        // though clients opening a new stream already get the device.
        *server.pick_after.borrow_mut() = Some(("set_default", "speaker".into()));
        let fresh = Fake::with(OURS, &["speaker"], &[(31, OURS)]);
        let mut moved = note(OURS, false);
        make_default(&server, &notes, &mut moved, || Ok(&fresh)).unwrap();
        assert_eq!(*server.log.borrow(), [format!("default {OURS}")]);
        assert!(fresh.log.borrow().is_empty());
        assert!(notes.all()[0].moved);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_the_expected_server_and_device_can_confirm_a_switch() {
        let mut moved = note(OURS, true);
        let fresh = Fake::with(OURS, &["speaker", "headphones"], &[(31, OURS)]);
        for output in [Some("speaker"), Some("headphones"), None] {
            *fresh.default.borrow_mut() = output.map(str::to_owned);
            assert!(check_published_default(&fresh, &moved).is_err());
        }
        *fresh.default.borrow_mut() = Some(OURS.to_owned());
        moved.server = "/run/user/2/pulse/native".into();
        assert!(check_published_default(&fresh, &moved).is_err());
        assert!(fresh.log.borrow().is_empty());
    }

    #[test]
    fn a_new_choice_after_the_server_accepts_the_switch_is_never_retried() {
        let dir = tempdir();
        let notes = Notes::at(dir.clone());
        let server = Fake::with("speaker", &["speaker", "headphones"], &[(31, OURS)]);
        *server.pick_after.borrow_mut() = Some(("set_default", "headphones".into()));
        let mut moved = note(OURS, false);
        let error = make_default(&server, &notes, &mut moved, || Ok(&server)).unwrap_err();
        assert_eq!(error.to_string(), "The audio output changed during setup");
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 0);
        assert_eq!(
            *server.log.borrow(),
            [format!("default {OURS}"), "unload 31".to_owned()]
        );
        assert_eq!(server.chosen().as_deref(), Some("headphones"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_output_picked_while_the_note_is_written_stays() {
        let dir = tempdir();
        let notes = Notes::at(dir.clone());
        let server = Fake::with("speaker", &["speaker", "headphones"], &[(31, OURS)]);
        // Picked after the first look, while the note goes to the disk.
        *server.pick_after.borrow_mut() = Some(("default_sink", "headphones".into()));
        let mut moved = note(OURS, false);
        assert!(make_default(&server, &notes, &mut moved, || Ok(&server)).is_err());
        assert!(server.log.borrow().is_empty(), "never switched");
        assert_eq!(server.chosen().as_deref(), Some("headphones"));
        // What the note says is undone without touching the choice.
        assert_eq!(give_back_stale(&notes, || Ok(&server)), 0);
        assert_eq!(*server.log.borrow(), ["unload 31"]);
        assert_eq!(server.chosen().as_deref(), Some("headphones"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_route_notes_of_this_user_are_read() {
        let dir = tempdir();
        let notes = Notes::at(dir.clone());
        notes.write(&mut note(OURS, false)).unwrap();
        std::fs::write(dir.join("speaker.json"), "{}").unwrap();
        std::fs::write(dir.join(format!("{LIVE}.json")), "not json").unwrap();
        std::fs::write(dir.join(format!("{OURS}.json.1.0.tmp")), "{}").unwrap();
        // A note must name the route its file is named for.
        let mut moved = note(OURS, true);
        moved.sink = LIVE.into();
        std::fs::write(
            dir.join("eternal_monitor_79_12345678.json"),
            serde_json::to_string(&moved).unwrap(),
        )
        .unwrap();
        let all = notes.all();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].sink, OURS);
        notes.remove(OURS);
        notes.remove(OURS);
        assert!(notes.all().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    fn tempdir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eternal-routes-{}-{:08x}",
            std::process::id(),
            getrandom::u32().unwrap()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
