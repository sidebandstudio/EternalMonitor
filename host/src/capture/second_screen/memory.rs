//! A second screen that could not start, remembered across app runs.
//!
//! On some PCs the virtual display never attaches or never shows a picture
//! (field reports: laptops with Intel and NVIDIA graphics). 0.3.3 remembered
//! that only until the app quit, so every app run spent the 30 s attempt
//! again and turned the driver on and off once. The failure is now saved
//! beside the settings with what decides it: this app's version, the virtual
//! display driver's version, the graphics cards with their driver versions,
//! and the Windows build. While those stay the same, Second screen sessions
//! start in the mirror and the host tries again after [`BACKOFF`]. A second
//! screen that shows a picture, a change in any of them, Try again, or
//! another mode forgets the failure.
//!
//! The update manifest may also name hardware where the second screen is
//! known not to start ([`crate::remote_config`]). On such a PC the first
//! Second screen connection of an app run saves a `hardware_rule` failure
//! without trying, so it is handled like any other: the mirror, the notice
//! with Try again, and the same waits. A PC where the second screen showed a
//! picture, or where Try again was clicked, is exempt from every rule for
//! good: a rule never moves a PC that works into the mirror.
//!
//! One failure has no wait that ends by itself: [`PANEL_LOST`], a hybrid
//! laptop whose built-in panel the virtual display took away until a
//! restart. Each try costs the user a black screen and a restart, so only
//! choosing Second screen again (Try again, or another mode and back) tries
//! it again, also after an update changes the fingerprint.
//!
//! The files are written by a [`Saver`] thread, never by the caller: the
//! caller holds the locks the transport takes at every pass, and a write on
//! a slow disk took 3 s, long enough for the iPad to give up. The thread
//! starts with the memory, before those locks, and lives as long as it.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, MutexGuard};
use serde::{Deserialize, Serialize};
use tracing::warn;

#[cfg(any(windows, test, debug_assertions))]
pub(super) const FILE_NAME: &str = "second-screen-state.json";

/// The graphics cards of a PC where the second screen showed a picture, or
/// Try again was clicked: no manifest rule applies there.
#[cfg(any(windows, test))]
pub(super) const RULE_FILE_NAME: &str = "second-screen-rule.json";

/// The app's note about a driver that fails on this PC, in the driver's own
/// folder, for whoever runs Setup next: only from [`DRIVER_FAILS`] failures
/// in a row on does Setup change a driver that is there (`Get-KeepReason` in
/// installer/scripts/vdd-driver-repair.ps1).
#[cfg(any(windows, test))]
pub(super) const NOTE_FILE: &str = "eternalmonitor-note.json";

/// One slow start says nothing about the driver.
#[cfg(any(windows, test))]
const DRIVER_FAILS: u32 = 2;

/// Saved for a manifest rule: nothing was tried.
const HARDWARE_RULE: &str = "hardware_rule";

/// The virtual display took the built-in panel away until the PC restarts.
/// Saved as an `attach_timeout` with `panel_lost` set: an older version
/// reads that as a timeout and waits, where it would drop a reason it
/// doesn't know and try again at once.
pub(crate) const PANEL_LOST: &str = "panel_lost";

/// The file's layout. Another value is ignored, like an unreadable file.
const FORMAT: u32 = 1;

const HOUR: u64 = 60 * 60;
const DAY: u64 = 24 * HOUR;

/// How long after the 1st, 2nd, … consecutive failure the host tries again;
/// after the last, every 7 days. A try costs one driver toggle (the PC's
/// screens blink and Windows plays its device sound) and up to 30 s on the
/// mirror, which the iPad shows meanwhile. The first wait is short because
/// one failure may pass: Windows still setting up its displays after a boot
/// or an update, or a display state that signing in again clears. A PC that
/// fails again is most likely one where it never works, so the wait grows to
/// a day, then a week: a few toggles a month at most. What usually fixes it,
/// a graphics driver, Windows or EternalMonitor update, changes the
/// fingerprint and tries again at once.
const BACKOFF: [Duration; 5] = [
    Duration::from_secs(HOUR),
    Duration::from_secs(6 * HOUR),
    Duration::from_secs(DAY),
    Duration::from_secs(3 * DAY),
    Duration::from_secs(7 * DAY),
];

/// The failures worth remembering: the driver was turned on and Windows gave
/// no usable display. A failed Enable task is not one: its notice already
/// says how to repair the install, and it costs no wait. Nor is a manifest
/// rule, but it is saved the same way.
const REMEMBERED: [&str; 5] = [
    "attach_timeout",
    "no_frames",
    "duplication_failed",
    HARDWARE_RULE,
    PANEL_LOST,
];

/// What decides whether the second screen can work on this PC. Every value
/// is one the session log already holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Fingerprint {
    pub app: String,
    pub display_driver: String,
    pub windows: String,
    /// Each graphics card's name and driver version, sorted.
    pub graphics: Vec<String>,
}

impl Fingerprint {
    /// This PC as it is now. Read before this app run turns the display on.
    #[cfg(windows)]
    pub(crate) fn current() -> Self {
        let os = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
        let mut graphics: Vec<String> = crate::vdd_snapshot::adapters()
            .into_iter()
            .map(|adapter| format!("{} {}", adapter.description.trim(), adapter.driver))
            .collect();
        graphics.sort();
        Self {
            app: env!("CARGO_PKG_VERSION").to_string(),
            display_driver: crate::vdd_settings::driver_version()
                .unwrap_or_else(|| "unknown".to_string()),
            windows: format!(
                "{}.{}",
                crate::diagnostics::registry_string(os, "CurrentBuildNumber"),
                crate::diagnostics::registry_dword(os, "UBR")
            ),
            graphics,
        }
    }

    /// Which parts differ from `other`, for the log.
    #[cfg(any(windows, test, debug_assertions))]
    fn changes(&self, other: &Self) -> Vec<&'static str> {
        [
            ("app", self.app != other.app),
            (
                "display_driver",
                self.display_driver != other.display_driver,
            ),
            ("windows", self.windows != other.windows),
            ("graphics", self.graphics != other.graphics),
        ]
        .into_iter()
        .filter_map(|(name, changed)| changed.then_some(name))
        .collect()
    }

    /// Whether a rule in the update manifest names this PC.
    #[cfg(any(windows, test))]
    pub(crate) fn matches_rule(&self, config: &crate::remote_config::Applied) -> bool {
        config.second_screen_rule(&self.graphics, &self.display_driver, &self.windows)
    }

    /// The graphics cards without their driver versions: a driver or
    /// Windows update keeps an override of a manifest rule.
    fn cards(&self) -> Vec<String> {
        self.graphics
            .iter()
            .map(|card| {
                card.rsplit_once(' ')
                    .map_or(card.as_str(), |(name, _)| name)
            })
            .map(str::to_string)
            .collect()
    }
}

/// `second-screen-rule.json`: the cards of a PC where the second screen
/// showed a picture or Try again was clicked.
#[derive(Debug, Serialize, Deserialize)]
struct Override {
    format: u32,
    cards: Vec<String>,
}

/// Manifest rules on this PC.
#[derive(Debug)]
struct Rule {
    /// Where [`Override`] is saved.
    path: PathBuf,
    /// A manifest rule names this PC.
    matched: bool,
    /// The second screen worked on these cards, or Try again was clicked,
    /// in this app run or an earlier one: no rule applies.
    exempt: bool,
    /// This app run saved the rule's failure once already; after another
    /// mode or the wait, it is tried like any failure.
    applied: bool,
}

/// The saved file. Without a failure it says there is none, for when the
/// file could not be removed.
#[derive(Debug, Serialize, Deserialize)]
struct File {
    format: u32,
    failure: Option<Record>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    fingerprint: Fingerprint,
    reason: String,
    /// Consecutive failed attempts with this fingerprint.
    failures: u32,
    /// When the last one failed, in seconds since 1970.
    failed_at: u64,
    /// The failure is [`PANEL_LOST`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    panel_lost: bool,
}

/// [`NOTE_FILE`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Note {
    format: u32,
    /// The driver's version: another one starts at no failures.
    driver: String,
    /// Starts in a row in which the driver showed no screen.
    failures: u32,
    /// A start took the built-in panel away ([`PANEL_LOST`]). Stays.
    panel_lost: bool,
}

/// Connections mirror without trying: why, and when the host tries again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hold {
    pub reason: &'static str,
    pub failures: u32,
    pub retry_in: Duration,
    /// No wait ends it: only choosing Second screen again ([`PANEL_LOST`]).
    /// `retry_in` is then zero.
    pub until_chosen: bool,
}

#[derive(Debug, Clone, Copy)]
struct Failed {
    reason: &'static str,
    failures: u32,
    failed_at: u64,
    /// Noted by this app run, not read from the file.
    this_run: bool,
}

/// Where the failure is saved and what it is for. Without one, as in unit
/// tests and off Windows, nothing is read, saved or held.
#[derive(Debug)]
struct Store {
    path: PathBuf,
    fingerprint: Fingerprint,
    /// The wall clock, in seconds since 1970, at `since`.
    wall: u64,
    since: Instant,
    io: Io,
    saver: Arc<Saver>,
}

/// The file operations, so tests can make them fail.
#[derive(Debug, Clone, Copy)]
struct Io {
    remove: fn(&Path) -> std::io::Result<()>,
    replace: fn(&Path, &[u8]) -> std::io::Result<()>,
    overwrite: fn(&Path, &[u8]) -> std::io::Result<()>,
}

#[cfg(any(windows, test, debug_assertions))]
impl Io {
    const FILES: Io = Io {
        remove: remove_file,
        replace: replace_file,
        overwrite: overwrite_file,
    };
}

/// How often a forgotten failure that could not be cleared from the file is
/// tried again, besides at each success and Try again.
const CLEAR_RETRY: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
pub(crate) struct Memory {
    store: Option<Store>,
    failed: Option<Failed>,
    /// The try after the saved failure's wait failed for a reason that
    /// passes. This app run then mirrors until Try again, as after any such
    /// failure, instead of trying again at each connection. The saved
    /// failure and its count stay for the next app run.
    excused: bool,
    rule: Option<Rule>,
    /// Where the driver's note is and what it says, on a driver that Setup
    /// installed.
    note: Option<(PathBuf, Note)>,
    /// When Windows last started, in seconds since 1970, once known.
    booted_at: Option<u64>,
}

impl Memory {
    /// Read the failure saved at `path`, if it is for `fingerprint`. `wall`
    /// is the time at `now` in seconds since 1970; later times count from
    /// `now` on the monotonic clock.
    /// Starts the thread that writes the files; call it holding no lock.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn load(path: PathBuf, fingerprint: Fingerprint, wall: u64, now: Instant) -> Self {
        Self::load_with(path, fingerprint, wall, now, spawn_writer)
    }

    #[cfg(any(windows, test, debug_assertions))]
    fn load_with(
        path: PathBuf,
        fingerprint: Fingerprint,
        wall: u64,
        now: Instant,
        spawn: Spawn,
    ) -> Self {
        let failed = match read(&path) {
            Ok(None) => None,
            Err(error) => {
                warn!(%error, "Ignoring an unreadable second screen record");
                let _ = remove_file(&path);
                None
            }
            // A lost panel stays saved through an update: see [`PANEL_LOST`].
            Ok(Some((record, reason)))
                if record.fingerprint != fingerprint && reason != PANEL_LOST =>
            {
                tracing::info!(
                    reason = %record.reason,
                    changed = %record.fingerprint.changes(&fingerprint).join(","),
                    "The second screen failed on this PC before, with another driver, Windows \
                     build or app version — trying it again"
                );
                let _ = remove_file(&path);
                None
            }
            Ok(Some((record, reason))) => Some(Failed {
                reason,
                failures: record.failures,
                failed_at: record.failed_at,
                this_run: false,
            }),
        };
        let saver = Arc::new(Saver::new(spawn));
        saver.start(now);
        #[cfg(test)]
        SAVERS.lock().push((path.clone(), Arc::downgrade(&saver)));
        let memory = Self {
            store: Some(Store {
                path,
                fingerprint,
                wall,
                since: now,
                io: Io::FILES,
                saver,
            }),
            failed,
            excused: false,
            rule: None,
            note: None,
            booted_at: None,
        };
        if let Some(failed) = memory.failed {
            let hold = memory.hold(now);
            tracing::info!(
                reason = failed.reason,
                failures = failed.failures,
                retry_in_s = hold.map_or(0, |hold| hold.retry_in.as_secs()),
                until_chosen = hold.is_some_and(|hold| hold.until_chosen),
                "The second screen failed on this PC before"
            );
        }
        memory
    }

    /// Read the driver's note at `path`.
    #[cfg(any(windows, test))]
    pub(crate) fn set_note(&mut self, path: PathBuf) {
        let Some(store) = &self.store else {
            return;
        };
        let driver = store.fingerprint.display_driver.clone();
        let saved = std::fs::read(&path)
            .ok()
            .and_then(|data| serde_json::from_slice::<Note>(&data).ok())
            .filter(|note| note.format == FORMAT);
        let note = Note {
            format: FORMAT,
            failures: saved
                .as_ref()
                .filter(|note| note.driver == driver)
                .map_or(0, |note| note.failures),
            panel_lost: saved.is_some_and(|note| note.panel_lost),
            driver,
        };
        self.note = Some((path, note));
    }

    /// The driver showed no screen, and nothing else explains it.
    pub(crate) fn note_driver_failed(&mut self) {
        self.change_note(|note| note.failures = note.failures.saturating_add(1));
    }

    /// The second screen captured a picture.
    pub(crate) fn note_driver_works(&mut self) {
        self.change_note(|note| note.failures = 0);
    }

    fn change_note(&mut self, change: impl FnOnce(&mut Note)) {
        let (Some((path, note)), Some(store)) = (self.note.as_mut(), &self.store) else {
            return;
        };
        let before = note.clone();
        change(note);
        if *note == before {
            return;
        }
        match serde_json::to_vec_pretty(note) {
            Ok(data) => store.save(path.clone(), Save::Note(data), Instant::now()),
            Err(error) => warn!(%error, "{}", NOTE_NOT_SAVED),
        }
    }

    /// Whether the driver fails on this PC, and never took the panel away.
    #[cfg(any(windows, test))]
    pub(crate) fn driver_fails(&self) -> bool {
        self.note
            .as_ref()
            .is_some_and(|(_, note)| note.failures >= DRIVER_FAILS && !note.panel_lost)
    }

    /// Whether a manifest rule names this PC. `path` holds the record of a
    /// PC where the second screen worked or Try again was clicked, which
    /// exempts it. Without a rule, or on an exempt PC, a failure saved for a
    /// rule is forgotten, as any forgotten failure is: the second screen is
    /// tried at the next connection, even if the file can't be cleared now.
    #[cfg(any(windows, test))]
    pub(crate) fn set_rule(&mut self, matched: bool, path: PathBuf) {
        let Some(store) = &self.store else {
            return;
        };
        let (since, cards) = (store.since, store.fingerprint.cards());
        let exempt = std::fs::read(&path)
            .ok()
            .and_then(|data| serde_json::from_slice::<Override>(&data).ok())
            .is_some_and(|saved| saved.format == FORMAT && saved.cards == cards);
        if matched && exempt {
            tracing::info!(
                "The update manifest names this PC's hardware, but the second screen worked \
                 or was tried here — not applying the rule"
            );
        }
        if (!matched || exempt) && self.failed.is_some_and(|f| f.reason == HARDWARE_RULE) {
            tracing::info!(
                "The update manifest's rule no longer applies to this PC — trying the second \
                 screen at the next connection"
            );
            self.failed = None;
            self.clear(since);
        }
        self.rule = Some(Rule {
            path,
            matched,
            exempt,
            applied: false,
        });
    }

    /// A Second screen connection with nothing saved, on a PC a manifest rule
    /// names: save its failure, once per app run, and hold like after any
    /// failure.
    pub(crate) fn hold_for_rule(&mut self, now: Instant) -> Option<Hold> {
        let rule = self.rule.as_mut()?;
        if !rule.matched || rule.exempt || rule.applied || self.failed.is_some() {
            return None;
        }
        rule.applied = true;
        self.note_failure(HARDWARE_RULE, now)
    }

    /// A picture, or Try again: exempt this PC's cards from every manifest
    /// rule, in this app run and later ones. Saved once.
    fn note_worked(&mut self) {
        let (Some(rule), Some(store)) = (self.rule.as_mut(), &self.store) else {
            return;
        };
        if std::mem::replace(&mut rule.exempt, true) {
            return;
        }
        let saved = Override {
            format: FORMAT,
            cards: store.fingerprint.cards(),
        };
        match serde_json::to_vec_pretty(&saved) {
            Ok(data) => store.save(rule.path.clone(), Save::Worked(data), Instant::now()),
            Err(error) => warn!(%error, "{}", OVERRIDE_NOT_SAVED),
        }
    }

    fn wall(&self, now: Instant) -> Option<u64> {
        let store = self.store.as_ref()?;
        Some(
            store
                .wall
                .saturating_add(now.saturating_duration_since(store.since).as_secs()),
        )
    }

    /// The saved failure, while its wait lasts. A clock set back before the
    /// failure, or a time past the end of the clock, tries again rather than
    /// waiting longer.
    pub(crate) fn hold(&self, now: Instant) -> Option<Hold> {
        let failed = self.failed?;
        if failed.reason == PANEL_LOST {
            return Some(Hold {
                reason: failed.reason,
                failures: failed.failures,
                retry_in: Duration::ZERO,
                until_chosen: true,
            });
        }
        let wall = self.wall(now)?;
        let retry_at = failed
            .failed_at
            .checked_add(backoff(failed.failures).as_secs())?;
        (failed.failed_at..retry_at).contains(&wall).then(|| Hold {
            reason: failed.reason,
            failures: failed.failures,
            retry_in: Duration::from_secs(retry_at - wall),
            until_chosen: false,
        })
    }

    /// When Windows last started, in seconds since 1970: a lost panel saved
    /// before it was mended by that restart.
    #[cfg_attr(not(any(windows, test)), allow(dead_code))] // Windows reads the start.
    pub(crate) fn set_boot(&mut self, booted_at: u64) {
        self.booted_at = Some(booted_at);
    }

    /// Whether the saved failure is a lost panel that is still off: noted by
    /// this app run, or saved since Windows last started. Not one from before
    /// a restart, nor any while the start is unknown.
    pub(crate) fn panel_lost_now(&self) -> bool {
        self.failed.is_some_and(|failed| {
            failed.reason == PANEL_LOST
                && (failed.this_run
                    || self
                        .booted_at
                        .is_some_and(|booted_at| failed.failed_at >= booted_at))
        })
    }

    /// Whether a failure is saved, held or due, and not
    /// [`Memory::excused`].
    pub(crate) fn saved(&self) -> bool {
        self.failed.is_some() && !self.excused
    }

    /// The try after the wait failed for a reason that passes; see
    /// [`Memory::excused`].
    pub(crate) fn excuse(&mut self) {
        self.excused = true;
    }

    /// An attempt failed for `reason`. Saves it when it is one to remember,
    /// counting it after the failures before, and returns the wait.
    pub(crate) fn note_failure(&mut self, reason: &'static str, now: Instant) -> Option<Hold> {
        let reason = remembered(reason)?;
        let failed_at = self.wall(now)?;
        let failures = self.failed.map_or(0, |f| f.failures).saturating_add(1);
        let panel_lost = reason == PANEL_LOST;
        if panel_lost {
            self.change_note(|note| note.panel_lost = true);
        }
        let store = self.store.as_ref()?;
        match encode(Some(Record {
            fingerprint: store.fingerprint.clone(),
            reason: if panel_lost { "attach_timeout" } else { reason }.to_string(),
            failures,
            failed_at,
            panel_lost,
        })) {
            Ok(data) => store.save(store.path.clone(), Save::Failure(data), now),
            Err(error) => warn!(%error, "{}", FAILURE_NOT_SAVED),
        }
        self.excused = false;
        self.failed = Some(Failed {
            reason,
            failures,
            failed_at,
            this_run: true,
        });
        self.hold(now)
    }

    /// Forget the saved failure. Whether there was one. A file that can't
    /// be removed (another program holds it) is replaced by one that says
    /// there is no failure, or overwritten in place with that, so the next
    /// app run doesn't hold either. When none works, see
    /// [`Saving::uncleared`]. `now` paces those retries; `success` (a picture
    /// or Try again) retries at once.
    pub(crate) fn forget(&mut self, now: Instant, success: bool) -> bool {
        if success {
            self.note_worked();
        }
        let forgot = self.failed.take().is_some();
        self.excused = false;
        if forgot || (success && self.uncleared().is_some()) {
            self.clear(now);
        } else {
            self.retry_clear(now);
        }
        forgot
    }

    /// Try again to clear a forgotten failure the file still holds, a
    /// minute after the last try. The transport calls this at every tick,
    /// whatever the mode and however the second screen is doing.
    pub(crate) fn retry_clear(&mut self, now: Instant) {
        if self
            .uncleared()
            .is_some_and(|tried| now.saturating_duration_since(tried) >= CLEAR_RETRY)
        {
            self.clear(now);
        }
    }

    fn clear(&mut self, now: Instant) {
        if let Some(store) = &self.store {
            store.save(store.path.clone(), Save::Clear, now);
        }
    }

    /// See [`Saving::uncleared`].
    fn uncleared(&self) -> Option<Instant> {
        self.store.as_ref()?.saver.saving.lock().uncleared
    }

    /// What writes the files, to wait for at quit.
    pub(crate) fn saver(&self) -> Option<Arc<Saver>> {
        Some(Arc::clone(&self.store.as_ref()?.saver))
    }
}

impl Store {
    fn save(&self, path: PathBuf, save: Save, now: Instant) {
        self.saver.queue(Job {
            path,
            save,
            io: self.io,
            now,
        });
    }
}

/// The memory is gone: its writer ends once the files asked for are written.
impl Drop for Store {
    fn drop(&mut self) {
        self.saver.saving.lock().closed = true;
        self.saver.work.notify_all();
    }
}

/// Writes the files on its own thread, one at a time and in the order they
/// were asked for, so the threads that decide what they hold never wait for
/// the disk. A file's next state replaces one still waiting to be written:
/// an earlier state never lands after a later one. Asking only queues and
/// wakes the thread, which sleeps while there is nothing to write.
#[derive(Debug)]
pub(crate) struct Saver {
    saving: Mutex<Saving>,
    /// Wakes the writer: a file to write, or the memory is gone.
    work: Condvar,
    /// Wakes [`Saver::flush`]: a file was written.
    idle: Condvar,
    #[cfg(any(windows, test, debug_assertions))]
    spawn: Spawn,
}

/// Starts the writer's thread, so tests can count the threads or fail them.
#[cfg(any(windows, test, debug_assertions))]
type Spawn = fn(Box<dyn FnOnce() + Send>) -> std::io::Result<()>;

#[cfg(any(windows, test, debug_assertions))]
fn spawn_writer(write: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("second-screen-save".into())
        .spawn(write)
        .map(drop)
}

/// How long after the writer's thread failed to start the 1st, 2nd, …
/// time in a row it is started again; after the last, every minute.
#[cfg(any(windows, test, debug_assertions))]
const START_RETRY: [Duration; 4] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(60),
];

#[derive(Debug, Default)]
struct Saving {
    jobs: VecDeque<Job>,
    writer: Writer,
    /// The writer is writing a file it took from `jobs`.
    busy: bool,
    /// The memory is gone; see [`Store`]'s `Drop`.
    closed: bool,
    /// The forgotten failure may still be in the file: since this time, a
    /// clear is waiting, or removing, replacing and overwriting it all
    /// failed. This app run treats it as cleared and tries again at the next
    /// success or Try again, or a minute later; the next app run may hold
    /// until the wait ends or the user clicks Try again.
    uncleared: Option<Instant>,
    /// Clearing failed and was logged once in this app run.
    clear_failure_logged: bool,
}

#[derive(Debug, Default, Clone, Copy)]
#[cfg_attr(not(any(windows, test, debug_assertions)), allow(dead_code))]
enum Writer {
    /// Not started yet, or ended with the memory.
    #[default]
    Stopped,
    Running,
    /// Its thread could not start, `tries` times in a row, the last at `at`.
    /// The files wait for [`Saver::retry_start`], or for quitting to start
    /// it once more.
    Failed {
        tries: u32,
        at: Instant,
    },
}

#[derive(Debug)]
struct Job {
    path: PathBuf,
    save: Save,
    io: Io,
    /// When the caller asked for it, on the caller's clock.
    now: Instant,
}

#[derive(Debug)]
enum Save {
    /// The failure's record, encoded.
    Failure(Vec<u8>),
    /// No failure: see [`clear`].
    Clear,
    /// The [`Override`] of the manifest rules, encoded.
    Worked(Vec<u8>),
    /// The driver's [`Note`], encoded.
    Note(Vec<u8>),
}

const FAILURE_NOT_SAVED: &str = "Could not save the second screen record";

const NOTE_NOT_SAVED: &str = "Could not save the note about the second screen's driver";

const OVERRIDE_NOT_SAVED: &str = "Could not save that the second screen worked on this PC — an \
                                  update manifest rule may apply again at the next app run";

impl Saver {
    #[cfg(any(windows, test, debug_assertions))]
    fn new(spawn: Spawn) -> Self {
        Self {
            saving: Mutex::default(),
            work: Condvar::new(),
            idle: Condvar::new(),
            spawn,
        }
    }

    /// Start the writer's thread. Only from a thread that holds no lock:
    /// starting a thread takes as long as Windows takes.
    #[cfg(any(windows, test, debug_assertions))]
    fn start(self: &Arc<Self>, now: Instant) {
        let tries = {
            let mut saving = self.saving.lock();
            let tries = match saving.writer {
                Writer::Running => return,
                Writer::Stopped => 0,
                Writer::Failed { tries, .. } => tries,
            };
            saving.writer = Writer::Running;
            tries
        };
        let saver = Arc::clone(self);
        match (self.spawn)(Box::new(move || saver.write())) {
            Ok(()) if tries > 0 => {
                tracing::info!(tries, "Started saving the second screen record");
            }
            Ok(()) => {}
            Err(error) => {
                if tries == 0 {
                    warn!(
                        %error,
                        "Could not start saving the second screen record — trying again later"
                    );
                }
                self.saving.lock().writer = Writer::Failed {
                    tries: tries.saturating_add(1),
                    at: now,
                };
                // A quit waiting for the writer gives up.
                self.idle.notify_all();
            }
        }
    }

    /// Start the writer again if its thread could not start, once the wait
    /// after the last try is over. The caller holds no lock. When to call
    /// this again, while it still hasn't started.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn retry_start(self: &Arc<Self>, now: Instant) -> Option<Instant> {
        let due = self.saving.lock().writer.retry_at()?;
        if now >= due {
            self.start(now);
        }
        self.saving.lock().writer.retry_at()
    }

    fn queue(&self, job: Job) {
        {
            let mut saving = self.saving.lock();
            match job.save {
                Save::Failure(_) => saving.uncleared = None,
                Save::Clear => saving.uncleared = Some(job.now),
                Save::Worked(_) | Save::Note(_) => {}
            }
            saving.jobs.retain(|waiting| waiting.path != job.path);
            saving.jobs.push_back(job);
        }
        self.work.notify_one();
    }

    /// The writer's thread: sleeps until there is a file to write, until the
    /// memory is gone.
    #[cfg(any(windows, test, debug_assertions))]
    fn write(&self) {
        let mut saving = self.saving.lock();
        loop {
            if let Some(job) = saving.jobs.pop_front() {
                self.write_one(&mut saving, job);
            } else if saving.closed {
                break;
            } else {
                self.work.wait(&mut saving);
            }
        }
        saving.writer = Writer::Stopped;
    }

    #[cfg_attr(not(any(windows, test, debug_assertions)), allow(dead_code))]
    fn write_one(&self, saving: &mut MutexGuard<'_, Saving>, job: Job) {
        saving.busy = true;
        let result = MutexGuard::unlocked(saving, || job.run());
        saving.busy = false;
        saving.finish(&job, result);
        self.idle.notify_all();
    }

    /// Whether a file asked for is not written yet.
    pub(crate) fn pending(&self) -> bool {
        let saving = self.saving.lock();
        saving.busy || !saving.jobs.is_empty()
    }

    /// Wait up to `timeout` for every file asked for to be written. A writer
    /// that could not start is started once more: the caller, quitting,
    /// holds no lock. Never written here, as a write may take any time. Why
    /// a file wasn't written: `timeout`, or `no_writer` if it still can't
    /// start.
    pub(crate) fn flush(self: &Arc<Self>, timeout: Duration) -> Result<(), &'static str> {
        let deadline = Instant::now() + timeout;
        if !self.pending() {
            return Ok(());
        }
        #[cfg(any(windows, test, debug_assertions))]
        self.start(Instant::now());
        let mut saving = self.saving.lock();
        loop {
            if !saving.busy && saving.jobs.is_empty() {
                return Ok(());
            }
            if !matches!(saving.writer, Writer::Running) {
                return Err("no_writer");
            }
            if self.idle.wait_until(&mut saving, deadline).timed_out() {
                return match !saving.busy && saving.jobs.is_empty() {
                    true => Ok(()),
                    false => Err("timeout"),
                };
            }
        }
    }
}

#[cfg(any(windows, test, debug_assertions))]
impl Writer {
    fn retry_at(self) -> Option<Instant> {
        let Writer::Failed { tries, at } = self else {
            return None;
        };
        let index = (tries.max(1) as usize - 1).min(START_RETRY.len() - 1);
        Some(at + START_RETRY[index])
    }
}

impl Job {
    /// Replace the file at once, as the settings file is: a crash leaves the
    /// old content or the new one.
    fn run(&self) -> std::io::Result<()> {
        match &self.save {
            Save::Failure(data) | Save::Worked(data) | Save::Note(data) => {
                self.path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
                (self.io.replace)(&self.path, data)
            }
            Save::Clear => clear(&self.path, self.io),
        }
    }
}

impl Saving {
    fn finish(&mut self, job: &Job, result: std::io::Result<()>) {
        // A later state of the file is waiting; it decides.
        let superseded = self.jobs.iter().any(|later| later.path == job.path);
        match (&job.save, result) {
            (Save::Failure(_), Ok(())) => {}
            (Save::Failure(_), Err(error)) => warn!(%error, "{}", FAILURE_NOT_SAVED),
            (Save::Clear, Ok(())) => {
                if !superseded {
                    self.uncleared = None;
                }
            }
            (Save::Clear, Err(error)) => {
                if !std::mem::replace(&mut self.clear_failure_logged, true) {
                    warn!(
                        %error,
                        "Could not clear the second screen record — this app run treats it \
                         as cleared; the next may wait until it tries again or Try again is \
                         clicked"
                    );
                }
            }
            (Save::Worked(_), Ok(())) => tracing::info!(
                "The second screen worked or was tried on this PC — no update manifest rule \
                 applies here"
            ),
            (Save::Worked(_), Err(error)) => warn!(%error, "{}", OVERRIDE_NOT_SAVED),
            (Save::Note(_), Ok(())) => {}
            (Save::Note(_), Err(error)) => warn!(%error, "{}", NOTE_NOT_SAVED),
        }
    }
}

/// Every saver, for tests to wait for the files of theirs.
#[cfg(test)]
static SAVERS: Mutex<Vec<(PathBuf, std::sync::Weak<Saver>)>> = Mutex::new(Vec::new());

/// Leave no failure in the file: remove it; else replace it with one that
/// says there is none; else, when a handle another program holds allows
/// writing but not deleting, overwrite it in place. Torn by a crash, that
/// reads as unusable, which also means no failure. The last error.
fn clear(path: &Path, io: Io) -> std::io::Result<()> {
    match (io.remove)(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {}
        _ => return Ok(()),
    }
    let empty = encode(None)?;
    (io.replace)(path, &empty).or_else(|_| (io.overwrite)(path, &empty))
}

fn encode(failure: Option<Record>) -> std::io::Result<Vec<u8>> {
    let file = File {
        format: FORMAT,
        failure,
    };
    serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)
}

fn backoff(failures: u32) -> Duration {
    let index = (failures.max(1) as usize - 1).min(BACKOFF.len() - 1);
    BACKOFF[index]
}

fn remembered(reason: &str) -> Option<&'static str> {
    REMEMBERED.into_iter().find(|known| *known == reason)
}

/// The saved record and its reason. `Ok(None)` without a file or without a
/// failure in it; an error for one that cannot be used.
#[cfg(any(windows, test, debug_assertions))]
fn read(path: &Path) -> Result<Option<(Record, &'static str)>, String> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let file: File = serde_json::from_slice(&data).map_err(|error| error.to_string())?;
    if file.format != FORMAT {
        return Err(format!("format {}", file.format));
    }
    let Some(record) = file.failure else {
        return Ok(None);
    };
    if record.failures == 0 {
        return Err("no failures".to_string());
    }
    let reason = remembered(&record.reason).ok_or_else(|| format!("reason {}", record.reason))?;
    let reason = if record.panel_lost {
        PANEL_LOST
    } else {
        reason
    };
    Ok(Some((record, reason)))
}

#[cfg(any(windows, test, debug_assertions))]
fn remove_file(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

/// Through a temporary file and a rename.
#[cfg(any(windows, test, debug_assertions))]
fn replace_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data).and_then(|()| std::fs::rename(&tmp, path))
}

/// The existing file, truncated and written where it is.
#[cfg(any(windows, test, debug_assertions))]
fn overwrite_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)?;
    file.write_all(data)?;
    file.flush()
}

#[cfg(test)]
mod tests {
    use super::super::{
        attach, driver_supports_windows, next_step, note_attached, note_connected, note_image,
        note_windows, notice_failure, remembered_failure, retries_later, set_facts,
        set_task_health, start_proving, windows_notice, windows_unsupported, Driver, Failure, Step,
        TurnedOn, BLOCKED_EXTEND_RETRY, EXTEND_TIMEOUT, PANEL_LOST_BEFORE, PROVE_TIMEOUT,
        WINDOWS_10, WINDOWS_10_FAILED, WINDOWS_10_IPAD_NOTICE,
    };
    use super::*;
    use crate::capture::tests::{connect_viewer, hybrid_laptop, refuse_moved_mirror, NVIDIA};
    use crate::capture::OutputInfo;
    use crate::control::{CaptureTarget, SharedControl, VddStatus};
    use crate::diagnostics::tests::summary_fallback;
    use crate::transport::link::LinkId;
    use crate::vdd_device::VddProblem;
    use std::cell::Cell;

    /// 2027-01-15, an arbitrary wall clock for the first app run.
    const T0: u64 = 1_800_000_000;
    const ATTACH_TIMEOUT: Duration =
        Duration::from_secs(crate::capture::VDD_ATTACH_TIMEOUT_DEFAULT_SECS);

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eternal-second-screen-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        dir.join(FILE_NAME)
    }

    /// A laptop with Intel and NVIDIA graphics.
    fn laptop() -> Fingerprint {
        Fingerprint {
            app: "0.3.3".to_string(),
            display_driver: "25.7.23".to_string(),
            windows: "26100.2894".to_string(),
            graphics: vec![
                "Intel(R) UHD Graphics 31.0.101.4502".to_string(),
                "NVIDIA GeForce RTX 3050 Laptop GPU 32.0.15.6094".to_string(),
            ],
        }
    }

    /// An app run that starts `after` the first one, on the same PC, once
    /// the earlier ones' files are written.
    fn app_run(path: &Path, after: Duration) -> (Memory, Instant) {
        written(path);
        let start = Instant::now();
        let memory = Memory::load(path.to_path_buf(), laptop(), T0 + after.as_secs(), start);
        (memory, start)
    }

    fn hours(hours: u64) -> Duration {
        Duration::from_secs(hours * HOUR)
    }

    fn second_screen_with(memory: Memory) -> SharedControl {
        let shared = SharedControl::new(9876, 15_000_000);
        shared
            .running
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        *shared.vdd_status.lock() = VddStatus::WaitingForClient;
        shared.second_screen.lock().memory = memory;
        shared
    }

    fn reconnect(shared: &SharedControl, now: Instant) {
        assert!(shared.session.lock().link_lost(LinkId::Udp).client_lost);
        connect_viewer(shared);
        note_connected(shared, now);
    }

    /// How long a test waits for a real write: mainpc's spinning disk, which
    /// every build there shares, stalls for 30 s at times.
    const DISK_WAIT: Duration = Duration::from_secs(120);

    /// Wait for the files of every memory saving in `path`'s folder.
    fn written(path: &Path) {
        let savers: Vec<_> = {
            let mut savers = SAVERS.lock();
            savers.retain(|(_, saver)| saver.strong_count() > 0);
            savers
                .iter()
                .filter(|(saved, _)| saved.parent() == path.parent())
                .filter_map(|(_, saver)| saver.upgrade())
                .collect()
        };
        for saver in savers {
            assert_eq!(saver.flush(DISK_WAIT), Ok(()), "written");
        }
    }

    /// The test's folder, once nothing writes to it.
    fn remove_folder(path: &Path) {
        written(path);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    fn exists(path: &Path) -> bool {
        written(path);
        Path::exists(path)
    }

    fn saved(path: &Path) -> serde_json::Value {
        written(path);
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    /// [`Saving::uncleared`], once `memory`'s files are written.
    fn uncleared(memory: &Memory) -> Option<Instant> {
        written(&memory.store.as_ref().unwrap().path);
        memory.uncleared()
    }

    fn clear_failure_logged(memory: &Memory) -> bool {
        let store = memory.store.as_ref().unwrap();
        written(&store.path);
        store.saver.saving.lock().clear_failure_logged
    }

    /// A display that never attaches, on a paused clock. `turned_on` says
    /// how its Enable left the PC's screens.
    struct NeverAttaches {
        start: Instant,
        elapsed: Cell<Duration>,
        enables: Cell<u32>,
        disables: Cell<u32>,
        turned_on: TurnedOn,
    }

    impl NeverAttaches {
        fn new(start: Instant) -> Self {
            Self {
                start,
                elapsed: Cell::new(Duration::ZERO),
                enables: Cell::new(0),
                disables: Cell::new(0),
                turned_on: TurnedOn::Beside,
            }
        }
    }

    impl Driver for NeverAttaches {
        fn outputs(&self) -> Vec<OutputInfo> {
            vec![OutputInfo {
                adapter_index: 0,
                output_index: 0,
                device_name: "primary".to_string(),
                width: 1920,
                height: 1080,
                left: 0,
                top: 0,
                is_primary: true,
                adapter_name: "Test GPU".to_string(),
                adapter_id: (0, 1),
            }]
        }

        fn prepare(&self, _outputs: &[OutputInfo]) {}

        fn set_enabled(&self, enabled: bool) -> bool {
            let count = if enabled {
                &self.enables
            } else {
                &self.disables
            };
            count.set(count.get() + 1);
            true
        }

        fn turned_on(&self) -> TurnedOn {
            self.turned_on
        }

        fn now(&self) -> Instant {
            self.start + self.elapsed.get()
        }

        fn sleep(&self, duration: Duration) {
            self.elapsed.set(self.elapsed.get() + duration);
        }
    }

    /// The hybrid laptop: the Enable took the built-in panel away until a
    /// restart. The display stays on, so the desktop stays on the iPad, and
    /// no wait ends the hold: not the next app run a week later, not an
    /// update, not a blocked mirror. Only choosing Second screen again tries
    /// it. The record reads as a timeout to an older version, which then
    /// waits instead of trying at once.
    #[test]
    fn a_lost_panel_is_held_until_second_screen_is_chosen_again() {
        let path = temp_file("panel-lost");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let driver = NeverAttaches {
            turned_on: TurnedOn::PanelLost,
            ..NeverAttaches::new(start)
        };
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!((driver.enables.get(), driver.disables.get()), (1, 0));
        assert_eq!(driver.now(), start, "no attach wait, no toggle gap");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert_eq!(remembered_failure(&shared), Some(PANEL_LOST));
        assert!(!retries_later(&shared), "the notice says how to try again");
        let record = &saved(&path)["failure"];
        assert_eq!(
            (
                &record["reason"],
                &record["panel_lost"],
                &record["failures"]
            ),
            (
                &serde_json::json!("attach_timeout"),
                &serde_json::json!(true),
                &serde_json::json!(1)
            )
        );

        // A week later, after an update, with Windows refusing the mirror.
        written(&path);
        let later = Instant::now();
        let updated = Fingerprint {
            app: "0.3.6".to_string(),
            ..laptop()
        };
        let memory = Memory::load(path.clone(), updated, T0 + 7 * DAY, later);
        let shared = second_screen_with(memory);
        refuse_moved_mirror(&shared);
        connect_viewer(&shared);
        note_connected(&shared, later);
        for day in [0, 1, 30] {
            let now = later + Duration::from_secs(day * DAY);
            reconnect(&shared, now);
            assert_eq!(next_step(&shared, now), Step::Nothing, "day {day}");
        }
        assert_eq!(remembered_failure(&shared), Some(PANEL_LOST));
        let hold = shared.second_screen.lock().memory.hold(later).unwrap();
        assert!(hold.until_chosen);

        // Choosing it again (another mode, then Second screen) tries it.
        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
        assert_eq!(next_step(&shared, later), Step::Nothing);
        assert!(!exists(&path));
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        *shared.vdd_status.lock() = VddStatus::WaitingForClient;
        assert_eq!(next_step(&shared, later), Step::Attach);
        remove_folder(&path);
    }

    /// The home page asks for a restart only while the panel is off: in
    /// the app run that lost it, and in a later one before the PC restarts.
    /// After the restart the panel is back, and the notice only says that
    /// Second screen waits to be chosen again.
    #[test]
    fn a_lost_panel_asks_for_a_restart_only_until_the_pc_restarted() {
        let path = temp_file("panel-lost-notice");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let driver = NeverAttaches {
            turned_on: TurnedOn::PanelLost,
            ..NeverAttaches::new(start)
        };
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(notice_failure(&shared), Some(PANEL_LOST));
        // The user quits and starts the app again, with no restart between:
        // Windows started an hour before the failure.
        for (booted_at, notice) in [
            (T0 - HOUR, PANEL_LOST),
            // The restart, ten minutes after it.
            (T0 + 600, PANEL_LOST_BEFORE),
        ] {
            let (mut memory, later) = app_run(&path, Duration::from_secs(1200));
            memory.set_boot(booted_at);
            let shared = second_screen_with(memory);
            connect_viewer(&shared);
            note_connected(&shared, later);
            assert_eq!(next_step(&shared, later), Step::Nothing, "held");
            assert_eq!(remembered_failure(&shared), Some(PANEL_LOST));
            assert_eq!(notice_failure(&shared), Some(notice), "{booted_at}");
        }
        // Without the start known, a saved one counts as from before.
        let (memory, later) = app_run(&path, Duration::from_secs(1200));
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, later), Step::Nothing);
        assert_eq!(notice_failure(&shared), Some(PANEL_LOST_BEFORE));
        remove_folder(&path);
    }

    /// The field case: the display never attaches. The next app run mirrors
    /// at once, without the driver or the 30 s wait, says why once per
    /// connection, and tries again after the wait.
    #[test]
    fn a_display_that_never_attaches_is_remembered_by_the_next_app_run() {
        let path = temp_file("never");
        let (memory, start) = app_run(&path, Duration::ZERO);
        assert_eq!(memory.hold(start), None, "nothing saved yet");
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let driver = NeverAttaches::new(start);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert_eq!(saved(&path)["failure"]["reason"], "attach_timeout");
        assert_eq!(saved(&path)["failure"]["failures"], 1);
        assert_eq!(
            saved(&path)["failure"]["fingerprint"]["display_driver"],
            "25.7.23"
        );
        assert!(retries_later(&shared));

        // The next app run, ten minutes later.
        let (memory, start) = app_run(&path, Duration::from_secs(600));
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        note_connected(&shared, start);
        assert_eq!(next_step(&shared, start), Step::Nothing, "no Enable");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert_eq!(remembered_failure(&shared), Some("attach_timeout"));
        assert!(retries_later(&shared), "the notice says it tries again");
        let hold = shared.second_screen.lock().memory.hold(start).unwrap();
        assert_eq!(hold.failures, 1);
        // Saved when the 30 s wait ended, an hour before the next try.
        assert_eq!(
            hold.retry_in,
            hours(1) + ATTACH_TIMEOUT - Duration::from_secs(600)
        );

        // Reconnects during the wait stay on the mirror.
        for minute in 1..50 {
            let now = start + Duration::from_secs(60 * minute);
            reconnect(&shared, now);
            assert_eq!(next_step(&shared, now), Step::Nothing);
        }
        // After it, the next connection tries again, and failing again
        // doubles down on the wait.
        let later = start + hours(1);
        reconnect(&shared, later);
        assert_eq!(next_step(&shared, later), Step::Attach);
        let driver = NeverAttaches::new(later);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(driver.enables.get(), 1);
        assert_eq!(saved(&path)["failure"]["failures"], 2);
        let hold = shared.second_screen.lock().memory.hold(driver.now());
        assert_eq!(hold.map(|h| h.retry_in), Some(hours(6)));
        remove_folder(&path);
    }

    /// Setup changes a driver only where the note names failures of its own,
    /// more than one in a row, and no start that took the panel away.
    #[test]
    fn the_drivers_own_failures_are_noted_for_setup() {
        let path = temp_file("driver-note");
        let note = path.with_file_name(NOTE_FILE);
        let run = |version: &str| {
            written(&path);
            let fingerprint = Fingerprint {
                display_driver: version.to_string(),
                ..laptop()
            };
            let mut memory = Memory::load(path.clone(), fingerprint, T0, Instant::now());
            memory.set_note(note.clone());
            second_screen_with(memory)
        };
        let fails = |shared: &SharedControl| shared.second_screen.lock().memory.driver_fails();
        let failed = |shared: &SharedControl, problem, blocked| {
            shared.second_screen.lock().note_driver(problem, blocked);
        };

        use crate::capture::second_screen::Windows;

        // Repeated no-monitor starts on Windows 10 are not evidence
        // that Setup should change a working driver.
        let shared = run("25.7.23");
        shared.second_screen.lock().windows = Windows::Tried;
        for _ in 0..2 {
            failed(&shared, Some(VddProblem::NoDisplay), false);
        }
        assert!(!exists(&note));
        assert!(!fails(&shared));

        // Nothing here says that the driver itself is at fault.
        shared.second_screen.lock().windows = Windows::Supported;
        for problem in [
            None,
            Some(VddProblem::NotExtended),
            Some(VddProblem::NotInstalled),
            Some(VddProblem::SignatureBlocked),
            // A restart is due, or somebody switched it off.
            Some(VddProblem::DriverError(Some(14))),
            Some(VddProblem::DriverError(Some(22))),
        ] {
            failed(&shared, problem, false);
        }
        failed(&shared, Some(VddProblem::NoDisplay), true);
        let away = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        shared.second_screen.lock().fake_desktop_away = Some(away.clone());
        failed(&shared, Some(VddProblem::NoDisplay), false);
        failed(&shared, Some(VddProblem::DriverError(None)), false);
        assert!(!exists(&note));

        // A driver that can't load says so on the lock screen too.
        failed(&shared, Some(VddProblem::DriverError(Some(31))), true);
        assert_eq!(saved(&note)["failures"], 1);
        shared.second_screen.lock().memory.note_driver_works();
        away.store(false, std::sync::atomic::Ordering::Relaxed);

        // Once is a slow start. A picture starts the count again.
        failed(&shared, Some(VddProblem::NoDisplay), false);
        assert_eq!(saved(&note)["failures"], 1);
        assert_eq!(saved(&note)["format"], 1);
        assert!(!fails(&shared));
        shared.second_screen.lock().memory.note_driver_works();
        assert_eq!(saved(&note)["failures"], 0);
        failed(&shared, Some(VddProblem::NoDisplay), false);
        assert!(!fails(&shared));

        // Twice in a row, also in another app run. Trying again doesn't
        // forget it.
        let shared = run("25.7.23");
        failed(&shared, Some(VddProblem::DriverError(Some(10))), false);
        assert!(fails(&shared));
        shared
            .second_screen
            .lock()
            .memory
            .forget(Instant::now(), false);
        assert_eq!(saved(&note)["failures"], 2);

        // Another driver starts at none. A lost panel stays, whichever.
        let shared = run("26.12.3");
        assert!(!fails(&shared));
        failed(&shared, Some(VddProblem::NoDisplay), false);
        failed(&shared, Some(VddProblem::NoDisplay), false);
        assert!(fails(&shared));
        shared
            .second_screen
            .lock()
            .memory
            .note_failure(PANEL_LOST, Instant::now());
        assert!(!fails(&shared));
        assert_eq!(saved(&note)["panel_lost"], true);
        let shared = run("25.7.23");
        shared.second_screen.lock().memory.note_driver_works();
        failed(&shared, Some(VddProblem::NoDisplay), false);
        failed(&shared, Some(VddProblem::NoDisplay), false);
        assert!(!fails(&shared));
        assert_eq!(saved(&note)["panel_lost"], true);
        remove_folder(&path);
    }

    /// A PC whose driver Setup didn't install has no note.
    #[test]
    fn another_apps_driver_is_never_noted() {
        let path = temp_file("no-note");
        let (memory, _) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        for _ in 0..3 {
            let problem = Some(VddProblem::NoDisplay);
            shared.second_screen.lock().note_driver(problem, false);
        }
        assert!(!shared.second_screen.lock().memory.driver_fails());
        assert!(!exists(&path.with_file_name(NOTE_FILE)));
    }

    #[test]
    fn a_second_screen_without_a_picture_is_remembered_until_one_shows() {
        let path = temp_file("picture");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        note_attached(&shared, "virtual".to_string());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 1, start);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("no_frames")
        );
        assert_eq!(saved(&path)["failure"]["reason"], "no_frames");

        // An app run two hours later is past the hour: it tries, and this
        // time the picture comes.
        let (memory, start) = app_run(&path, hours(2));
        assert_eq!(memory.hold(start), None);
        assert!(memory.saved());
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        note_connected(&shared, start);
        assert_eq!(next_step(&shared, start), Step::Attach);
        note_attached(&shared, "virtual".to_string());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 1, start);
        note_image(&shared, 1);
        assert!(!exists(&path), "a success forgets the failure");
        assert!(!shared.second_screen.lock().memory.saved());
        let (memory, start) = app_run(&path, hours(3));
        assert_eq!(memory.hold(start), None);
        assert!(!memory.saved());
        remove_folder(&path);
    }

    #[test]
    fn the_wait_grows_after_each_failure_up_to_a_week() {
        let path = temp_file("backoff");
        let expected = [1, 6, 24, 72, 168, 168, 168].map(hours);
        let mut elapsed = Duration::ZERO;
        for (count, wait) in (1..).zip(expected) {
            // Each failure comes in a new app run, right when it may try.
            let (mut memory, start) = app_run(&path, elapsed);
            assert_eq!(memory.hold(start), None, "failure {count} may try");
            let hold = memory.note_failure("attach_timeout", start).unwrap();
            assert_eq!((hold.failures, hold.retry_in), (count, wait));
            let second = Duration::from_secs(1);
            assert!(memory.hold(start + wait - second).is_some());
            assert_eq!(memory.hold(start + wait), None);
            let (reloaded, at) = app_run(&path, elapsed + wait - second);
            assert_eq!(reloaded.hold(at).map(|h| h.failures), Some(count));
            elapsed += wait;
        }
        // A clock set back before the failure tries rather than waiting on.
        let (memory, start) = app_run(&path, elapsed - hours(169));
        assert_eq!(memory.hold(start), None);
        assert!(memory.saved());
        remove_folder(&path);
    }

    #[test]
    fn a_driver_windows_or_app_update_tries_again_at_once() {
        type Change = (&'static str, fn(&mut Fingerprint));
        let changes: [Change; 5] = [
            ("display_driver", |f| f.display_driver = "25.11.3".into()),
            ("windows", |f| f.windows = "26100.3194".into()),
            ("app", |f| f.app = "0.3.4".into()),
            ("graphics", |f| {
                f.graphics[1] = "NVIDIA GeForce RTX 3050 Laptop GPU 32.0.15.6614".into()
            }),
            ("graphics", |f| f.graphics.pop().map(drop).unwrap()),
        ];
        for (name, change) in changes {
            let path = temp_file("fingerprint");
            let (mut memory, start) = app_run(&path, Duration::ZERO);
            memory.note_failure("duplication_failed", start).unwrap();
            let (same, at) = app_run(&path, Duration::from_secs(60));
            assert!(same.hold(at).is_some(), "the same PC waits");

            let mut updated = laptop();
            change(&mut updated);
            assert_eq!(laptop().changes(&updated), [name]);
            let at = Instant::now();
            let memory = Memory::load(path.clone(), updated, T0 + 60, at);
            assert_eq!(memory.hold(at), None, "{name}");
            assert!(!memory.saved());
            assert!(!exists(&path), "{name}");
            remove_folder(&path);
        }
    }

    #[test]
    fn try_again_or_another_mode_forgets_the_failure() {
        for how in ["try again", "another mode"] {
            let path = temp_file("reset");
            let (mut memory, start) = app_run(&path, Duration::ZERO);
            memory.note_failure("attach_timeout", start).unwrap();
            let (memory, start) = app_run(&path, Duration::from_secs(60));
            let shared = second_screen_with(memory);
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, start), Step::Nothing);
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);

            if how == "try again" {
                shared.retry_second_screen();
            } else {
                *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
                assert_eq!(next_step(&shared, start), Step::Nothing);
                // Back to Second screen: the next capture generation waits
                // for the viewer again.
                *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
                *shared.vdd_status.lock() = VddStatus::WaitingForClient;
            }
            assert!(!exists(&path), "{how}");
            assert_eq!(next_step(&shared, start), Step::Attach, "{how}");
            let (memory, start) = app_run(&path, Duration::from_secs(120));
            assert_eq!(memory.hold(start), None, "{how}");
            remove_folder(&path);
        }
    }

    #[test]
    fn an_unreadable_or_old_record_is_ignored() {
        let record = |format: u32, reason: &str, failures: u32| {
            serde_json::json!({
                "format": format,
                "failure": {
                    "fingerprint": laptop(),
                    "reason": reason,
                    "failures": failures,
                    "failed_at": T0,
                },
            })
            .to_string()
        };
        let contents = [
            String::new(),
            "{".to_string(),
            "not json".to_string(),
            "[]".to_string(),
            "null".to_string(),
            r#"{"format":1}"#.to_string(),
            // Older layouts: without a fingerprint, and the flat one.
            r#"{"reason":"attach_timeout","failed_at":1800000000}"#.to_string(),
            serde_json::json!({
                "format": 1,
                "fingerprint": laptop(),
                "reason": "attach_timeout",
                "failures": 1,
                "failed_at": T0,
            })
            .to_string(),
            record(2, "attach_timeout", 1),
            record(1, "enable_failed", 1),
            record(1, "attach_timeout", 0),
            r#"{"format":1,"failure":{"fingerprint":{"app":7},"reason":"no_frames","failures":1,"failed_at":1}}"#
                .to_string(),
        ];
        for content in contents {
            let path = temp_file("corrupt");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &content).unwrap();
            let (mut memory, start) = app_run(&path, Duration::ZERO);
            assert_eq!(memory.hold(start), None, "{content}");
            assert!(!memory.saved(), "{content}");
            // The next failure is saved as usual.
            memory.note_failure("no_frames", start).unwrap();
            let (reloaded, at) = app_run(&path, Duration::from_secs(1));
            assert_eq!(reloaded.hold(at).map(|h| h.reason), Some("no_frames"));
            remove_folder(&path);
        }
        // Bytes that are not text, and a record that matches, for contrast.
        let path = temp_file("binary");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, [0xff, 0xfe, 0x00, 0x80]).unwrap();
        assert!(!app_run(&path, Duration::ZERO).0.saved());
        std::fs::write(&path, record(1, "attach_timeout", 3)).unwrap();
        let (memory, start) = app_run(&path, Duration::ZERO);
        assert_eq!(memory.hold(start).map(|h| h.failures), Some(3));
        remove_folder(&path);
    }

    /// [`NeverAttaches`], as when Windows shows the second screen as a copy
    /// of the main one: its device is ready, and the desktop kept off it.
    struct Copied<'a> {
        display: NeverAttaches,
        shared: &'a SharedControl,
    }

    impl Driver for Copied<'_> {
        fn outputs(&self) -> Vec<OutputInfo> {
            self.display.outputs()
        }

        fn prepare(&self, outputs: &[OutputInfo]) {
            self.display.prepare(outputs);
        }

        fn set_enabled(&self, enabled: bool) -> bool {
            self.display.set_enabled(enabled)
        }

        fn report(&self, failure: Failure) {
            if failure == Failure::AttachTimeout {
                *self.shared.vdd_problem.lock() = Some(VddProblem::NotExtended);
            }
        }

        fn now(&self) -> Instant {
            self.display.now()
        }

        fn sleep(&self, duration: Duration) {
            self.display.sleep(duration);
        }
    }

    /// The 0.3.4 beta field case: a laptop whose screen Windows moved to the
    /// card EternalMonitor doesn't run on, so the mirror shows nothing, and
    /// then a start that didn't attach (Windows showed the second screen as
    /// a copy). 0.3.4-beta.1 saved it for an hour: eight connections got no
    /// picture. Now nothing is saved, and the next connection tries the
    /// second screen again.
    #[test]
    fn a_failure_while_the_mirror_is_blocked_is_tried_again_at_the_next_connection() {
        let path = temp_file("mirror-blocked");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        refuse_moved_mirror(&shared);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let driver = NeverAttaches::new(start);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert!(!exists(&path), "nothing saved for later connections");
        assert!(retries_later(&shared), "the notice says it tries again");
        // The next connection, a minute later.
        let later = driver.now() + Duration::from_secs(60);
        reconnect(&shared, later);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
        assert_eq!(next_step(&shared, later), Step::Attach);
        let driver = NeverAttaches::new(later);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(driver.enables.get(), 1);
        assert!(!exists(&path));
        // Nor is anything held at the next app run.
        let (memory, _) = app_run(&path, Duration::from_secs(300));
        assert!(!memory.saved());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A failure saved while the mirror worked (as by 0.3.4-beta.1), and a
    /// picture-less second screen from this app run, keep the iPad on the
    /// mirror only while the mirror works.
    #[test]
    fn no_failure_keeps_a_blocked_mirror_on_screen() {
        use super::super::note_capture_error;
        let path = temp_file("saved-then-blocked");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.note_failure("attach_timeout", start).unwrap();
        let (memory, start) = app_run(&path, Duration::from_secs(600));
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        note_connected(&shared, start);
        assert_eq!(next_step(&shared, start), Step::Nothing, "held, as before");
        // The mirror's capture is refused.
        refuse_moved_mirror(&shared);
        let now = start + Duration::from_secs(60);
        reconnect(&shared, now);
        assert_eq!(next_step(&shared, now), Step::Attach, "the saved hold");
        assert_eq!(saved(&path)["failure"]["failures"], 1, "kept for later");
        // It attaches but shows no picture: back to the (blocked) mirror for
        // this connection only.
        note_attached(&shared, "virtual".to_string());
        assert_eq!(next_step(&shared, now), Step::Switch);
        start_proving(&shared, 1, now);
        note_capture_error(&shared, 1);
        assert_eq!(
            next_step(&shared, now),
            Step::Fallback("duplication_failed")
        );
        assert_eq!(saved(&path)["failure"]["failures"], 1, "not counted");
        let next = now + Duration::from_secs(60);
        reconnect(&shared, next);
        assert_eq!(next_step(&shared, next), Step::Attach, "this app run's");
        remove_folder(&path);
    }

    /// Once the mirror works again (the screen back on the app's card),
    /// failures are remembered as on every PC where it works.
    #[test]
    fn a_mirror_that_works_again_remembers_failures_as_before() {
        let path = temp_file("mirror-unblocked");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        refuse_moved_mirror(&shared);
        set_facts(&shared, Some(hybrid_laptop(false)));
        crate::capture::note_mirror_works(&shared, Some(&hybrid_laptop(false).adapters[0]));
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let driver = NeverAttaches::new(start);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(saved(&path)["failure"]["reason"], "attach_timeout");
        let later = driver.now() + Duration::from_secs(60);
        reconnect(&shared, later);
        assert_eq!(next_step(&shared, later), Step::Nothing, "the mirror");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        remove_folder(&path);
    }

    /// Review round 1: on a PC where the mirror works, Windows may refuse it
    /// for a moment while the desktop changes mode. Unless the display
    /// configuration wires its screen to another card than the one capture
    /// runs on, a failure is saved and held, and a manifest rule holds,
    /// exactly as before: not without facts, nor with the screen on that
    /// card.
    #[test]
    fn a_refusal_without_a_card_mismatch_keeps_failures_and_rules_as_before() {
        use crate::capture::note_gpu_refused;
        for facts in [None, Some(hybrid_laptop(false))] {
            let refuse = |shared: &SharedControl| {
                set_facts(shared, facts.clone());
                note_gpu_refused(shared, r"\\.\DISPLAY1", facts.clone(), Some(NVIDIA));
            };
            let path = temp_file("refused-same-card");
            let (memory, start) = app_run(&path, Duration::ZERO);
            let shared = second_screen_with(memory);
            refuse(&shared);
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, start), Step::Attach);
            let driver = NeverAttaches::new(start);
            attach(&shared, &driver, ATTACH_TIMEOUT);
            assert_eq!(saved(&path)["failure"]["reason"], "attach_timeout");
            let later = driver.now() + Duration::from_secs(60);
            reconnect(&shared, later);
            assert_eq!(next_step(&shared, later), Step::Nothing, "{facts:?}");
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
            remove_folder(&path);
            // The next app run, the failure saved: held at once.
            let path = temp_file("refused-same-card-saved");
            let (mut memory, start) = app_run(&path, Duration::ZERO);
            memory.note_failure("attach_timeout", start).unwrap();
            let (memory, start) = app_run(&path, Duration::from_secs(600));
            let shared = second_screen_with(memory);
            refuse(&shared);
            connect_viewer(&shared);
            note_connected(&shared, start);
            assert_eq!(next_step(&shared, start), Step::Nothing, "{facts:?}");
            remove_folder(&path);
            // A manifest rule naming this PC.
            let path = temp_file("refused-same-card-rule");
            let (memory, start) = ruled_run(&path, Duration::ZERO, true);
            let shared = second_screen_with(memory);
            refuse(&shared);
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, start), Step::Nothing, "{facts:?}");
            assert_eq!(remembered_failure(&shared), Some(HARDWARE_RULE));
            remove_folder(&path);
        }
    }

    /// Review round 1: the mirror was refused with its screen on the other
    /// card, and the second screen ran. Windows moved the screen back
    /// meanwhile, so the mirror works again, though nothing captured it to
    /// say so. A failure of the second screen then is saved, and the next
    /// connection mirrors, as on any PC where the mirror works.
    #[test]
    fn a_screen_moved_back_during_the_second_screen_saves_its_failure() {
        use super::super::note_capture_error;
        let path = temp_file("moved-back");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        refuse_moved_mirror(&shared);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        note_attached(&shared, "virtual".to_string());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 1, start);
        set_facts(&shared, Some(hybrid_laptop(false)));
        note_capture_error(&shared, 1);
        assert_eq!(
            next_step(&shared, start),
            Step::Fallback("duplication_failed")
        );
        assert_eq!(saved(&path)["failure"]["reason"], "duplication_failed");
        assert_eq!(saved(&path)["failure"]["failures"], 1);
        let later = start + Duration::from_secs(60);
        reconnect(&shared, later);
        assert_eq!(next_step(&shared, later), Step::Nothing, "the mirror");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        remove_folder(&path);
        // And a start that times out once the screen is back is saved too.
        let path = temp_file("moved-back-attach");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        refuse_moved_mirror(&shared);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        set_facts(&shared, Some(hybrid_laptop(false)));
        attach(&shared, &NeverAttaches::new(start), ATTACH_TIMEOUT);
        assert_eq!(saved(&path)["failure"]["reason"], "attach_timeout");
        remove_folder(&path);
    }

    /// Run `f` on a thread of its own, and fail if it hasn't returned
    /// within 10 s: it waited on a read of the graphics cards.
    fn within<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(f());
        });
        finished
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("{what} waited on the graphics cards"))
    }

    /// The mirror refused with its screen on the other card, as the
    /// capture's own read found it, while refreshes read `reader`.
    fn refuse_reading(shared: &SharedControl, reader: super::super::facts::Reader) {
        super::super::facts_cache(shared).use_reader(reader);
        crate::capture::note_gpu_refused(
            shared,
            r"\\.\DISPLAY1",
            Some(hybrid_laptop(true)),
            Some(NVIDIA),
        );
    }

    /// Review round 2: reading the graphics cards is a driver call. One that
    /// never returns must not hold up the transport: a connection and the
    /// steps after it go on at once, and decide as on a PC where the mirror
    /// works (a saved failure keeps the iPad on the mirror). One read runs,
    /// however many passes ask.
    #[test]
    fn a_stuck_graphics_card_read_never_delays_a_connection_or_a_step() {
        use super::super::facts::tests::stuck_reader;
        let path = temp_file("stuck-facts");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.note_failure("attach_timeout", start).unwrap();
        let (memory, start) = app_run(&path, Duration::from_secs(600));
        let shared = second_screen_with(memory);
        *shared.vdd_status.lock() = VddStatus::Failed;
        let (reader, reads, release) =
            stuck_reader(Some(hybrid_laptop(true)), super::super::facts::tests::QUICK);
        refuse_reading(&shared, reader);
        connect_viewer(&shared);
        let deciding = shared.clone();
        let steps = within("a connection", move || {
            note_connected(&deciding, start);
            (0..40)
                .map(|tick| next_step(&deciding, start + Duration::from_millis(250 * tick)))
                .collect::<Vec<_>>()
        });
        assert!(steps.iter().all(|step| *step == Step::Nothing), "{steps:?}");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed, "held");
        let read = || reads.load(std::sync::atomic::Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(20);
        while read() == 0 {
            assert!(Instant::now() < deadline, "the refusal's refresh began");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(read(), 1, "one read");
        drop(release);
        remove_folder(&path);
    }

    /// A fresh snapshot that a refresh read, with the screen on the other
    /// card, still keeps a start that times out from being saved for an
    /// hour.
    #[test]
    fn a_fresh_card_mismatch_still_keeps_the_failure_unsaved() {
        let path = temp_file("fresh-facts");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        let reader = super::super::facts::Reader::new(
            || Some(hybrid_laptop(true)),
            Box::leak(Box::new(crate::stall::Lanes::new())),
            super::super::facts::tests::QUICK,
        );
        refuse_reading(&shared, reader);
        let cache = super::super::facts_cache(&shared);
        let deadline = Instant::now() + Duration::from_secs(20);
        while cache.fresh().is_none() {
            assert!(Instant::now() < deadline, "the refusal's refresh read");
            std::thread::sleep(Duration::from_millis(10));
        }
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let driver = NeverAttaches::new(start);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert!(!exists(&path), "nothing saved");
        let later = driver.now() + Duration::from_secs(60);
        reconnect(&shared, later);
        assert_eq!(next_step(&shared, later), Step::Attach, "tried again");
        written(&path);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Review round 2: a snapshot with the screen on the other card that is
    /// stale, or whose refresh was given up on, is no evidence: the failure
    /// is saved and the next connection mirrors, as on the candidate.
    #[test]
    fn a_stale_or_timed_out_card_mismatch_saves_the_failure_as_before() {
        use super::super::facts::tests::{stuck_reader, PATIENT, QUICK};
        use super::super::facts::FRESH_FOR;
        for timed_out in [false, true] {
            let path = temp_file("stale-facts");
            let (memory, start) = app_run(&path, Duration::ZERO);
            let shared = second_screen_with(memory);
            // A stale snapshot's refresh never returns meanwhile.
            let limits = if timed_out { QUICK } else { PATIENT };
            let (reader, _reads, release) = stuck_reader(Some(hybrid_laptop(true)), limits);
            refuse_reading(&shared, reader);
            let cache = super::super::facts_cache(&shared);
            if timed_out {
                set_facts(&shared, Some(hybrid_laptop(true)));
                let deadline = Instant::now() + Duration::from_secs(20);
                while cache.fresh().is_some() {
                    assert!(Instant::now() < deadline, "the stuck read is given up on");
                    std::thread::sleep(Duration::from_millis(10));
                }
            } else {
                let old = Instant::now().checked_sub(FRESH_FOR).unwrap();
                cache.set(old, Some(hybrid_laptop(true)));
            }
            connect_viewer(&shared);
            let deciding = shared.clone();
            let later = within("a start", move || {
                assert_eq!(next_step(&deciding, start), Step::Attach);
                let driver = NeverAttaches::new(start);
                attach(&deciding, &driver, ATTACH_TIMEOUT);
                driver.now() + Duration::from_secs(60)
            });
            assert_eq!(saved(&path)["failure"]["reason"], "attach_timeout");
            reconnect(&shared, later);
            assert_eq!(next_step(&shared, later), Step::Nothing, "the mirror");
            drop(release);
            remove_folder(&path);
        }
    }

    /// Review round 1: while the mirror is blocked and Windows keeps showing
    /// the second screen as a copy of the main one, every connection turned
    /// the display on and off again. Now the next start waits
    /// [`BLOCKED_EXTEND_RETRY`], the "choose Extend" and graphics card
    /// notices stay, and Try again starts at once.
    #[test]
    fn while_the_mirror_is_blocked_a_copied_second_screen_is_tried_every_2_minutes() {
        let path = temp_file("blocked-copied");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        refuse_moved_mirror(&shared);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let copied = Copied {
            display: NeverAttaches::new(start),
            shared: &shared,
        };
        attach(&shared, &copied, ATTACH_TIMEOUT);
        let failed_at = copied.now();
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert!(!exists(&path), "nothing saved");
        assert!(retries_later(&shared));
        let notices = |shared: &SharedControl| {
            assert_eq!(
                *shared.vdd_problem.lock(),
                Some(VddProblem::NotExtended),
                "choose Extend"
            );
            assert_eq!(
                shared.gpu_diagnosis.lock().as_ref().unwrap().screen_gpu,
                "AMD Radeon 780M Graphics",
                "switch graphics cards"
            );
        };
        notices(&shared);
        // Connections within the wait mirror, with no new start.
        for after in [10, 60, 119] {
            let now = failed_at + Duration::from_secs(after);
            reconnect(&shared, now);
            assert_eq!(next_step(&shared, now), Step::Nothing, "{after} s");
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
            assert!(retries_later(&shared));
            notices(&shared);
        }
        assert_eq!(copied.display.enables.get(), 1);
        // After it, the next connection tries again.
        let now = failed_at + BLOCKED_EXTEND_RETRY;
        reconnect(&shared, now);
        assert_eq!(next_step(&shared, now), Step::Attach);
        let copied = Copied {
            display: NeverAttaches::new(now),
            shared: &shared,
        };
        attach(&shared, &copied, ATTACH_TIMEOUT);
        assert_eq!(copied.display.enables.get(), 1);
        let now = copied.now() + Duration::from_secs(5);
        reconnect(&shared, now);
        assert_eq!(next_step(&shared, now), Step::Nothing, "the wait again");
        // Try again starts at once.
        shared.retry_second_screen();
        assert_eq!(next_step(&shared, now), Step::Attach);
        assert!(!exists(&path));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());

        // With the mirror working, such a failure is saved and held as
        // before, well past the wait.
        let path = temp_file("copied-mirror-works");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let copied = Copied {
            display: NeverAttaches::new(start),
            shared: &shared,
        };
        attach(&shared, &copied, ATTACH_TIMEOUT);
        assert_eq!(saved(&path)["failure"]["reason"], "attach_timeout");
        let later = copied.now() + BLOCKED_EXTEND_RETRY * 2;
        reconnect(&shared, later);
        assert_eq!(next_step(&shared, later), Step::Nothing, "held an hour");
        remove_folder(&path);
    }

    /// Review round 1: a PC that works, waking to the lock screen (or a UAC
    /// prompt) during the picture check, mirrored for an hour at the next
    /// app run. A failure Windows' desktop explains is only for this run.
    #[test]
    fn a_blocked_desktop_falls_back_for_this_app_run_only() {
        use crate::capture::recovery::{passing_error, CaptureBlock, CaptureUnavailable};
        for reason in ["duplication_failed", "no_frames"] {
            let path = temp_file("blocked");
            let (memory, start) = app_run(&path, Duration::ZERO);
            let shared = second_screen_with(memory);
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, start), Step::Attach);
            note_attached(&shared, "virtual".to_string());
            assert_eq!(next_step(&shared, start), Step::Switch);
            start_proving(&shared, 1, start);
            // What the capture stage does with the lock screen's error, or
            // with an ACCESS_LOST it keeps retrying.
            let error: Box<dyn std::error::Error + Send + Sync> = Box::new(CaptureUnavailable {
                block: CaptureBlock::SecureDesktop,
                detail: String::new(),
            });
            assert!(passing_error(error.as_ref()));
            super::super::note_interruption(&shared, 1);
            if reason == "duplication_failed" {
                super::super::note_capture_error(&shared, 1);
            }
            assert_eq!(
                next_step(&shared, start + PROVE_TIMEOUT),
                Step::Fallback(reason)
            );
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
            assert!(!exists(&path), "{reason}: nothing saved");
            assert!(!retries_later(&shared));
            // This app run keeps mirroring until Try again, as in 0.3.3.
            let later = start + hours(2);
            reconnect(&shared, later);
            assert_eq!(next_step(&shared, later), Step::Nothing);
            // The next one tries at once.
            let (memory, start) = app_run(&path, Duration::from_secs(60));
            assert!(!memory.saved());
            let shared = second_screen_with(memory);
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, start), Step::Attach, "{reason}");
        }
    }

    /// Round 5: a try after the wait that failed for a reason that passes
    /// kept the expired record, so every later connection in that app run
    /// turned the driver on again.
    #[test]
    fn a_passing_failure_after_the_wait_mirrors_for_the_rest_of_the_app_run() {
        use super::super::{note_capture_error, note_interruption};
        let path = temp_file("expired-then-passing");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.note_failure("no_frames", start).unwrap();
        // The next app run is past the hour, so it tries, and the lock
        // screen ends the try.
        let (memory, start) = app_run(&path, hours(2));
        assert!(memory.saved() && memory.hold(start).is_none());
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        note_attached(&shared, "virtual".to_string());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 1, start);
        note_interruption(&shared, 1);
        note_capture_error(&shared, 1);
        assert_eq!(
            next_step(&shared, start + secs(1)),
            Step::Fallback("duplication_failed")
        );
        assert!(!retries_later(&shared));
        // This app run mirrors until Try again, without trying by itself.
        for minute in 1..=180 {
            let now = start + Duration::from_secs(60 * minute);
            reconnect(&shared, now);
            assert_eq!(next_step(&shared, now), Step::Nothing, "minute {minute}");
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        }
        // The saved count stays for the next app run's wait, and Try again
        // still forgets it.
        assert_eq!(saved(&path)["failure"]["failures"], 1);
        shared.retry_second_screen();
        assert!(!exists(&path));
        assert_eq!(next_step(&shared, start + hours(3)), Step::Attach);
        remove_folder(&path);
    }

    /// The second screen shown up to the switch, then proving itself.
    fn proving_second_screen(path: &Path) -> (SharedControl, Instant) {
        let (memory, start) = app_run(path, Duration::ZERO);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        note_attached(&shared, "virtual".to_string());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 1, start);
        (shared, start)
    }

    fn secs(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    /// Review round 2: a display change that passes gives the second screen
    /// a fresh window, and the picture that follows proves it.
    #[test]
    fn one_lost_desktop_then_a_picture_is_a_success() {
        use super::super::{note_interruption, note_recovery};
        let path = temp_file("loss-then-frames");
        let (shared, start) = proving_second_screen(&path);
        note_interruption(&shared, 1);
        note_recovery(&shared, 1, start + secs(4));
        assert_eq!(next_step(&shared, start + PROVE_TIMEOUT), Step::Nothing);
        assert_eq!(
            next_step(&shared, start + secs(4) + PROVE_TIMEOUT - secs(1)),
            Step::Nothing
        );
        note_image(&shared, 1);
        assert!(!super::super::proving(&shared));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert!(!exists(&path));
    }

    /// Review round 2: a lost desktop followed by an error that doesn't pass
    /// (the hybrid laptop's DXGI_ERROR_UNSUPPORTED) is the PC's failure.
    #[test]
    fn a_lost_desktop_then_an_unsupported_display_is_remembered() {
        use super::super::{note_interruption, note_persistent_error};
        let path = temp_file("loss-then-unsupported");
        let (shared, start) = proving_second_screen(&path);
        note_interruption(&shared, 1);
        note_persistent_error(&shared, 1);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("duplication_failed")
        );
        assert_eq!(saved(&path)["failure"]["reason"], "duplication_failed");
        remove_folder(&path);
    }

    /// Round 5: a retry that failed with an error that doesn't pass kept the
    /// recovery after it from restarting the window, and a retry that then
    /// failed with one that passes still saved the failure. The last retry
    /// decides.
    #[test]
    fn the_last_retry_after_a_lost_desktop_decides() {
        use super::super::{
            note_interruption, note_passing_retry_error, note_persistent_error, note_recovery,
        };
        // Lost at 1 s, UNSUPPORTED at 2 s, back at 4 s: the window runs to 9 s.
        let path = temp_file("unsupported-then-back");
        let (shared, start) = proving_second_screen(&path);
        note_interruption(&shared, 1);
        note_persistent_error(&shared, 1);
        note_recovery(&shared, 1, start + secs(4));
        assert_eq!(next_step(&shared, start + PROVE_TIMEOUT), Step::Nothing);
        assert_eq!(next_step(&shared, start + secs(8)), Step::Nothing);
        assert_eq!(
            next_step(&shared, start + secs(9)),
            Step::Fallback("no_frames")
        );
        assert_eq!(saved(&path)["failure"]["reason"], "no_frames");
        remove_folder(&path);

        // Lost, UNSUPPORTED, then another capturing app until the window
        // ends: this app run only.
        let path = temp_file("unsupported-then-passing");
        let (shared, start) = proving_second_screen(&path);
        note_interruption(&shared, 1);
        note_persistent_error(&shared, 1);
        note_passing_retry_error(&shared, 1);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("no_frames")
        );
        assert!(!exists(&path));
        assert!(!retries_later(&shared));
    }

    /// Round 4: losses that pass never save a failure, however many. The
    /// picture that follows proves the second screen; without one the stream
    /// goes back to the mirror for this app run only.
    #[test]
    fn passing_losses_never_save_a_failure() {
        use super::super::{note_interruption, note_recovery, LOSS_LIMIT};
        // Four losses, then a picture.
        let path = temp_file("four-then-frames");
        let (shared, start) = proving_second_screen(&path);
        for second in 1..=4 {
            note_interruption(&shared, 1);
            note_recovery(&shared, 1, start + secs(second));
        }
        assert_eq!(
            next_step(&shared, start + secs(4) + PROVE_TIMEOUT - secs(1)),
            Step::Nothing
        );
        note_image(&shared, 1);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert!(!exists(&path));

        // Four losses, and the desktop never comes back.
        let path = temp_file("four-then-nothing");
        let (shared, start) = proving_second_screen(&path);
        for second in 1..=4 {
            note_interruption(&shared, 1);
            if second < 4 {
                note_recovery(&shared, 1, start + secs(second));
            }
        }
        assert_eq!(
            next_step(&shared, start + secs(3) + PROVE_TIMEOUT),
            Step::Fallback("no_frames")
        );
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert!(!exists(&path), "this app run only");
        assert!(!retries_later(&shared));

        // A display that keeps dropping out ends the proof early, still for
        // this app run only.
        let path = temp_file("loss-limit");
        let (shared, start) = proving_second_screen(&path);
        for second in 1..=u64::from(LOSS_LIMIT) + 1 {
            note_interruption(&shared, 1);
            note_recovery(&shared, 1, start + secs(second));
        }
        assert_eq!(
            next_step(&shared, start + secs(9)),
            Step::Fallback("duplication_failed")
        );
        assert!(!exists(&path));
    }

    /// PR #110, review 4: D3D creation took 2.5 s, then DuplicateOutput
    /// stalled. The proof's deadline passes at 5 s while that call is
    /// outstanding, and its timeout lands at 5.5 s, after the proof is gone.
    /// Nothing is saved.
    #[test]
    fn a_proof_that_ends_during_a_time_limited_call_saves_nothing() {
        use super::super::{driver_call, note_capture_error, note_interruption};
        let path = temp_file("proof-during-call");
        let (shared, start) = proving_second_screen(&path);
        // The device call returned within its limit.
        drop(driver_call(&shared, 1));
        assert_eq!(next_step(&shared, start + secs(2)), Step::Nothing);
        let duplicating = driver_call(&shared, 1);
        assert_eq!(next_step(&shared, start + secs(4)), Step::Nothing);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("no_frames")
        );
        // The stall's error path, after the proof ended.
        drop(duplicating);
        note_interruption(&shared, 1);
        note_capture_error(&shared, 1);
        assert_eq!(next_step(&shared, start + secs(6)), Step::Nothing);
        assert!(!exists(&path), "a failure during a driver call was saved");
        assert!(!retries_later(&shared));

        // Unchanged otherwise: a call of another generation does not cover
        // this proof, and with none outstanding the same timeline is saved.
        let path = temp_file("proof-without-call");
        let (shared, start) = proving_second_screen(&path);
        drop(driver_call(&shared, 1));
        let _other = driver_call(&shared, 2);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("no_frames")
        );
        assert_eq!(saved(&path)["failure"]["reason"], "no_frames");
        remove_folder(&path);
    }

    /// PR #110 on 945873d's rule: the last duplication retry decides. A
    /// retry that stalls after one that failed for good passes, like a hung
    /// device; one that fails for good after a stall is the PC's.
    #[test]
    fn a_stalled_duplication_retry_counts_as_the_last_try() {
        use super::super::{
            driver_call, note_interruption, note_passing_retry_error, note_persistent_error,
        };
        let path = temp_file("unsupported-then-stall");
        let (shared, start) = proving_second_screen(&path);
        note_interruption(&shared, 1);
        note_persistent_error(&shared, 1);
        // What the access-lost ladder does with a retry that timed out.
        let retry = driver_call(&shared, 1);
        assert_eq!(next_step(&shared, start + secs(3)), Step::Nothing);
        drop(retry);
        note_passing_retry_error(&shared, 1);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("no_frames")
        );
        assert!(!exists(&path), "a failure whose last try stalled was saved");

        let path = temp_file("stall-then-unsupported");
        let (shared, start) = proving_second_screen(&path);
        note_interruption(&shared, 1);
        drop(driver_call(&shared, 1));
        note_passing_retry_error(&shared, 1);
        note_persistent_error(&shared, 1);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("duplication_failed")
        );
        assert_eq!(saved(&path)["failure"]["reason"], "duplication_failed");
        remove_folder(&path);
    }

    /// PR #110, review 5: a restart during a time-limited call. The new
    /// generation's own real failure is saved, the old call's guard cannot
    /// cover it or clear the new generation's own call.
    #[test]
    fn a_call_from_before_a_restart_does_not_cover_the_new_generation() {
        use super::super::{driver_call, note_capture_error, note_persistent_error};
        let path = temp_file("call-across-restart");
        let (shared, start) = proving_second_screen(&path);
        let old_call = driver_call(&shared, 1);
        // The supervisor restarts; generation 2 fails while opening the
        // display, before any call of its own.
        start_proving(&shared, 2, start + secs(1));
        note_persistent_error(&shared, 2);
        note_capture_error(&shared, 2);
        assert_eq!(
            next_step(&shared, start + secs(2)),
            Step::Fallback("duplication_failed")
        );
        assert_eq!(saved(&path)["failure"]["reason"], "duplication_failed");
        drop(old_call);
        remove_folder(&path);

        // The old guard ending does not clear the new generation's call.
        let path = temp_file("old-guard-new-call");
        let (shared, start) = proving_second_screen(&path);
        let old_call = driver_call(&shared, 1);
        start_proving(&shared, 2, start + secs(1));
        let _new_call = driver_call(&shared, 2);
        drop(old_call);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("no_frames")
        );
        assert!(
            !exists(&path),
            "a failure during generation 2's call was saved"
        );
    }

    /// Round 4: a full window after the desktop came back, with no picture,
    /// is the PC's failure.
    #[test]
    fn a_full_window_without_a_picture_after_a_recovery_is_remembered() {
        use super::super::{note_interruption, note_recovery};
        let path = temp_file("loss-recovery-nothing");
        let (shared, start) = proving_second_screen(&path);
        note_interruption(&shared, 1);
        note_recovery(&shared, 1, start + secs(2));
        let deadline = start + secs(2) + PROVE_TIMEOUT;
        assert_eq!(next_step(&shared, deadline - secs(1)), Step::Nothing);
        assert_eq!(next_step(&shared, deadline), Step::Fallback("no_frames"));
        assert_eq!(saved(&path)["failure"]["reason"], "no_frames");
        remove_folder(&path);
    }

    /// Review round 3: a loss behind the lock screen counted toward the
    /// three, so two more after unlocking saved a working display.
    #[test]
    fn losses_behind_a_secure_screen_do_not_count() {
        use super::super::{note_interruption, note_interruption_while, note_recovery};
        let path = temp_file("secure-loss");
        let (shared, start) = proving_second_screen(&path);
        note_interruption_while(&shared, 1, true);
        note_recovery(&shared, 1, start + secs(30));
        for second in [31, 32] {
            note_interruption(&shared, 1);
            note_recovery(&shared, 1, start + secs(second));
        }
        let unlocked = start + secs(32);
        assert_eq!(
            next_step(&shared, unlocked + PROVE_TIMEOUT - secs(1)),
            Step::Nothing
        );
        note_image(&shared, 1);
        assert!(!super::super::proving(&shared));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert!(!exists(&path), "nothing saved");
    }

    /// Review round 2: idle time said "the display may be off", but an iPad
    /// that connects sends Windows no input, so an idle, unlocked PC never
    /// saved a failure. Only a secure screen or displays that are off count.
    #[test]
    fn an_unlocked_pc_with_its_display_on_remembers_however_long_it_was_idle() {
        use super::super::away;
        assert!(!away(Some("Default"), Some(false)));
        assert!(!away(Some("Default"), None), "unknown power state");
        assert!(away(Some("Default"), Some(true)), "displays off");
        assert!(away(Some("Winlogon"), Some(false)), "secure screen");
        assert!(away(None, Some(false)), "the input desktop can't be opened");
        // An iPad-started attempt on such a PC, after any idle time: the
        // state machine has no idle input, and the failure is saved.
        let path = temp_file("idle");
        let (shared, start) = proving_second_screen(&path);
        let idle = hours(5);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT + idle),
            Step::Fallback("no_frames")
        );
        assert_eq!(saved(&path)["failure"]["reason"], "no_frames");
        remove_folder(&path);
    }

    fn locked(_: &Path) -> std::io::Result<()> {
        Err(std::io::Error::other("sharing violation"))
    }

    fn locked_write(_: &Path, _: &[u8]) -> std::io::Result<()> {
        Err(std::io::Error::other("sharing violation"))
    }

    /// Review round 2: a file another program holds without FILE_SHARE_DELETE
    /// can be neither removed nor replaced. This app run then acts as if it
    /// were cleared, and clears it at the next success. Round 3: nor
    /// overwritten, here; Mirror mode retried that every transport tick and
    /// warned each time.
    #[test]
    fn a_record_that_cant_be_cleared_is_retried_now_and_then() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static REMOVES: AtomicU32 = AtomicU32::new(0);
        fn counted(_: &Path) -> std::io::Result<()> {
            REMOVES.fetch_add(1, Ordering::Relaxed);
            Err(std::io::Error::other("sharing violation"))
        }
        let path = temp_file("locked");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.note_failure("attach_timeout", start).unwrap();
        written(&path);
        memory.store.as_mut().unwrap().io = Io {
            remove: counted,
            replace: locked_write,
            overwrite: locked_write,
        };
        assert!(memory.forget(start, false));
        assert!(!memory.saved() && uncleared(&memory).is_some());
        assert!(clear_failure_logged(&memory));
        assert_eq!(memory.hold(start), None, "this app run acts as cleared");
        // Mirror mode's ticks for the next minute don't touch the file.
        for tick in 1..1200 {
            assert!(!memory.forget(start + Duration::from_millis(50 * tick), false));
        }
        written(&path);
        assert_eq!(REMOVES.load(Ordering::Relaxed), 1);
        assert!(!memory.forget(start + CLEAR_RETRY, false));
        written(&path);
        assert_eq!(REMOVES.load(Ordering::Relaxed), 2, "once a minute");
        assert!(!memory.forget(start + CLEAR_RETRY, true));
        written(&path);
        assert_eq!(REMOVES.load(Ordering::Relaxed), 3, "and at each success");
        assert!(uncleared(&memory).is_some());
        // The residual: an app run starting now would still hold.
        let (next, at) = app_run(&path, secs(60));
        assert!(next.hold(at).is_some());
        // Only replacing works: the file then says there is no failure.
        memory.store.as_mut().unwrap().io = Io {
            remove: locked,
            replace: Io::FILES.replace,
            overwrite: locked_write,
        };
        assert!(!memory.forget(start + CLEAR_RETRY, true));
        assert!(uncleared(&memory).is_none());
        assert_eq!(saved(&path)["failure"], serde_json::Value::Null);
        let (next, at) = app_run(&path, secs(60));
        assert!(!next.saved() && next.hold(at).is_none());
        remove_folder(&path);
    }

    /// Round 4: the paced retry ran only while Second screen was not
    /// chosen, so a record that couldn't be cleared survived a working
    /// session and held again at the next app run.
    #[test]
    fn a_record_that_couldnt_be_cleared_is_cleared_during_a_working_session() {
        let path = temp_file("uncleared-session");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.note_failure("attach_timeout", start).unwrap();
        written(&path);
        memory.store.as_mut().unwrap().io = Io {
            remove: locked,
            replace: locked_write,
            overwrite: locked_write,
        };
        let later = start + hours(2);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        // Past the wait: the second screen is tried and shows a picture, but
        // the file is still held.
        assert_eq!(next_step(&shared, later), Step::Attach);
        note_attached(&shared, "virtual".to_string());
        assert_eq!(next_step(&shared, later), Step::Switch);
        start_proving(&shared, 1, later);
        note_image(&shared, 1);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert!(uncleared(&shared.second_screen.lock().memory).is_some());
        // The other program lets go; the transport's ticks clear it while
        // the second screen streams.
        shared
            .second_screen
            .lock()
            .memory
            .store
            .as_mut()
            .unwrap()
            .io = Io::FILES;
        let tried = uncleared(&shared.second_screen.lock().memory).unwrap();
        assert_eq!(next_step(&shared, tried + secs(30)), Step::Nothing);
        assert!(exists(&path), "paced: not yet");
        assert_eq!(next_step(&shared, tried + CLEAR_RETRY), Step::Nothing);
        assert!(!exists(&path));
        assert!(uncleared(&shared.second_screen.lock().memory).is_none());
        let (next, at) = app_run(&path, hours(3));
        assert!(!next.saved() && next.hold(at).is_none());
    }

    /// Review round 3: a handle that allows writing but not deleting defeats
    /// both the removal and the rename; the file is then written in place.
    #[test]
    fn a_record_that_cant_be_removed_or_renamed_is_overwritten_in_place() {
        let path = temp_file("in-place");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.note_failure("no_frames", start).unwrap();
        written(&path);
        memory.store.as_mut().unwrap().io = Io {
            remove: locked,
            replace: locked_write,
            overwrite: Io::FILES.overwrite,
        };
        assert!(memory.forget(start, true));
        assert!(uncleared(&memory).is_none() && !clear_failure_logged(&memory));
        assert_eq!(saved(&path)["failure"], serde_json::Value::Null);
        let (next, at) = app_run(&path, secs(60));
        assert!(!next.saved() && next.hold(at).is_none());
        // Torn halfway, it reads as unusable: no failure either.
        std::fs::write(&path, &std::fs::read(&path).unwrap()[..10]).unwrap();
        let (next, at) = app_run(&path, secs(120));
        assert!(!next.saved() && next.hold(at).is_none());
        remove_folder(&path);
    }

    /// Review round 1: a success whose file could not be removed left the
    /// failure for the next app run. The file then says there is none.
    #[test]
    fn a_cleared_record_loads_as_none() {
        let path = temp_file("cleared");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.note_failure("no_frames", start).unwrap();
        written(&path);
        replace_file(&path, &encode(None).unwrap()).unwrap();
        let (memory, start) = app_run(&path, Duration::from_secs(60));
        assert_eq!(memory.hold(start), None);
        assert!(!memory.saved());
        assert!(exists(&path), "a cleared file is not unreadable");
        assert_eq!(saved(&path)["failure"], serde_json::Value::Null);
        remove_folder(&path);
    }

    /// Review round 1: a corrupt time near the end of the clock overflowed.
    #[test]
    fn a_failure_at_the_end_of_the_clock_tries_again() {
        let path = temp_file("overflow");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for failed_at in [u64::MAX, u64::MAX - 10] {
            let file = serde_json::json!({
                "format": 1,
                "failure": {
                    "fingerprint": laptop(),
                    "reason": "attach_timeout",
                    "failures": u32::MAX,
                    "failed_at": failed_at,
                },
            });
            std::fs::write(&path, file.to_string()).unwrap();
            let start = Instant::now();
            let mut memory = Memory::load(path.clone(), laptop(), u64::MAX - 5, start);
            assert!(memory.saved());
            assert_eq!(memory.hold(start), None);
            assert_eq!(memory.hold(start + hours(1_000_000)), None);
            let hold = memory.note_failure("attach_timeout", start + hours(1));
            assert_eq!(hold, None, "the count saturates, the wait can't end");
            assert_eq!(saved(&path)["failure"]["failures"], u32::MAX);
        }
        remove_folder(&path);
    }

    /// The example manifest's config: its first rule names [`laptop`].
    fn example_config() -> crate::remote_config::Applied {
        let example: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../proto/testdata/latest_remote_config.json"
        ))
        .unwrap();
        crate::remote_config::Applied {
            rollout: None,
            config: crate::remote_config::parse_config(Some(&example["windows"]["config"])),
        }
    }

    fn rule_file(path: &Path) -> PathBuf {
        path.with_file_name(RULE_FILE_NAME)
    }

    /// An app run on a PC the manifest's rule names, or no longer names.
    fn ruled_run(path: &Path, after: Duration, matched: bool) -> (Memory, Instant) {
        let (mut memory, start) = app_run(path, after);
        memory.set_rule(matched, rule_file(path));
        (memory, start)
    }

    #[test]
    fn the_example_rule_names_the_hybrid_laptop_only() {
        let config = example_config();
        assert!(laptop().matches_rule(&config));
        let mut updated = laptop();
        updated.display_driver = "25.11.3".into();
        assert!(!updated.matches_rule(&config));
        let mut desktop = laptop();
        desktop.graphics = vec!["NVIDIA GeForce RTX 4080 32.0.15.6094".into()];
        assert!(!desktop.matches_rule(&config));
        assert!(!laptop().matches_rule(&crate::remote_config::read(
            Path::new("/nonexistent/remote-config.json"),
            T0
        )));
    }

    /// Windows 10 without the display driver: a Second screen connection
    /// mirrors at once, with no Enable, and says why: its own log line, and
    /// the iPad's notice lasts a few seconds from each connection. Neither a
    /// failure an earlier version saved, Try again, nor choosing Second
    /// screen again turns the driver on. The summary names `no_driver`.
    #[test]
    fn on_windows_10_without_the_driver_second_screen_mirrors_at_once() {
        let path = temp_file("windows-10");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.note_failure("attach_timeout", start);
        let shared = second_screen_with(memory);
        note_windows(&shared, Some(19045), false, false);
        assert!(
            windows_unsupported(&shared),
            "Settings and the home page say so"
        );
        connect_viewer(&shared);
        let (fallback, log, step) = summary_fallback(&shared, || {
            note_connected(&shared, start);
            next_step(&shared, start)
        });
        assert_eq!(step, Step::Nothing, "no Enable");
        assert_eq!(fallback, Some("no_driver"));
        assert!(
            log.contains("Second screen held: needs Windows 11") && log.contains(WINDOWS_10),
            "{log}"
        );
        assert!(
            !log.contains("second_screen_fallback") && !log.contains("remembered"),
            "an expected hold is no fallback for the daily check: {log}"
        );
        assert!(shared.vdd_worker.queue.lock().commands.is_empty());
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert_eq!(remembered_failure(&shared), Some(WINDOWS_10));
        assert_eq!(notice_failure(&shared), Some(WINDOWS_10));
        let generation =
            crate::supervisor::CURRENT_GENERATION.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            crate::capture::tests::reconcile_virtual_display(
                &CaptureTarget::VirtualExtended,
                &shared,
                generation
            ),
            Some(CaptureTarget::PrimaryAuto),
            "the mirror"
        );
        // The iPad's notice, for a while from the connection.
        assert!(windows_notice(&shared, start));
        assert!(windows_notice(
            &shared,
            start + WINDOWS_10_IPAD_NOTICE - secs(1)
        ));
        assert!(!windows_notice(&shared, start + WINDOWS_10_IPAD_NOTICE));

        // The next connection says it again, without the saved failure.
        let later = start + Duration::from_secs(60);
        let (log, step) = logs(|| {
            reconnect(&shared, later);
            next_step(&shared, later)
        });
        assert_eq!(step, Step::Nothing);
        assert!(
            log.contains("Second screen held: needs Windows 11")
                && !log.contains("second_screen_fallback")
                && !log.contains("remembered"),
            "{log}"
        );
        assert!(windows_notice(&shared, later));

        shared.retry_second_screen();
        assert_eq!(next_step(&shared, later), Step::Nothing, "Try again");
        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
        assert_eq!(next_step(&shared, later), Step::Nothing);
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        *shared.vdd_status.lock() = VddStatus::WaitingForClient;
        assert_eq!(next_step(&shared, later), Step::Nothing, "chosen again");
        assert_eq!(remembered_failure(&shared), Some(WINDOWS_10));
        assert!(shared.vdd_worker.queue.lock().commands.is_empty());
    }

    /// Windows 11, an unknown build and the tester's override try the
    /// second screen as before, with no Windows 10 notice.
    #[test]
    fn windows_11_and_the_windows_10_override_try_the_second_screen() {
        assert!(!driver_supports_windows(Some(19045), false));
        assert!(!driver_supports_windows(Some(21999), false));
        assert!(driver_supports_windows(Some(22000), false));
        assert!(driver_supports_windows(Some(26200), false));
        assert!(driver_supports_windows(None, false));
        assert!(driver_supports_windows(Some(19045), true));
        for (build, forced) in [
            (Some(26200), false),
            (Some(22000), false),
            (None, false),
            (Some(19045), true),
        ] {
            let path = temp_file("windows-11");
            let (memory, start) = app_run(&path, Duration::ZERO);
            let shared = second_screen_with(memory);
            // The driver read is for Windows 10 only.
            note_windows(&shared, build, forced, false);
            assert!(!windows_unsupported(&shared));
            connect_viewer(&shared);
            note_connected(&shared, start);
            assert_eq!(
                next_step(&shared, start),
                Step::Attach,
                "{build:?} {forced}"
            );
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Attaching);
            assert!(!windows_notice(&shared, start));
            // A start that fails is remembered as on Windows 11, with its
            // usual notice and Try again.
            attach(&shared, &NeverAttaches::new(start), ATTACH_TIMEOUT);
            assert_eq!(notice_failure(&shared), Some("attach_timeout"));
            assert!(!windows_unsupported(&shared));
            assert!(!windows_notice(&shared, start + ATTACH_TIMEOUT));
        }
    }

    /// How a start goes on a Windows 10 PC with the display driver.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Start {
        Attaches,
        /// The device runs, and Windows adds no monitor (#233).
        NoMonitor,
        /// Nothing attaches, and the device can't say why.
        TimesOut,
        /// The Enable task fails.
        EnableFails,
    }

    /// [`NeverAttaches`], with its display starting as `start` says. A
    /// failure reports the device's problem, when `reports` names one, as
    /// the Windows driver does.
    struct Windows10 {
        display: NeverAttaches,
        start: Start,
        reports: Option<(SharedControl, VddProblem)>,
    }

    impl Windows10 {
        fn new(at: Instant, start: Start) -> Self {
            Self {
                display: NeverAttaches::new(at),
                start,
                reports: None,
            }
        }

        fn reporting(self, shared: &SharedControl, problem: VddProblem) -> Self {
            Self {
                reports: Some((shared.clone(), problem)),
                ..self
            }
        }

        fn on(&self) -> bool {
            self.display.enables.get() > self.display.disables.get()
        }
    }

    impl Driver for Windows10 {
        fn outputs(&self) -> Vec<OutputInfo> {
            let mut outputs = self.display.outputs();
            if self.start == Start::Attaches && self.on() {
                outputs.push(OutputInfo {
                    device_name: "virtual".to_string(),
                    width: 1600,
                    height: 1200,
                    left: 1920,
                    is_primary: false,
                    ..outputs[0].clone()
                });
            }
            outputs
        }

        fn prepare(&self, outputs: &[OutputInfo]) {
            self.display.prepare(outputs);
        }

        fn set_enabled(&self, enabled: bool) -> bool {
            self.display.set_enabled(enabled)
        }

        fn enable(&self) -> Result<(), crate::vdd::EnableReport> {
            self.display.set_enabled(true);
            if self.start == Start::EnableFails {
                self.display.disables.set(self.display.disables.get() + 1);
                return Err(Err("display task failed"));
            }
            Ok(())
        }

        fn device(&self) -> Option<crate::vdd_device::DeviceState> {
            (self.start == Start::NoMonitor && self.on())
                .then_some(crate::vdd_device::DeviceState::NoMonitor)
        }

        fn report(&self, _failure: Failure) {
            if let Some((shared, problem)) = &self.reports {
                *shared.vdd_problem.lock() = Some(*problem);
            }
        }

        fn now(&self) -> Instant {
            self.display.now()
        }

        fn sleep(&self, duration: Duration) {
            self.display.sleep(duration);
        }
    }

    /// Field data, PC 0.3.4 on Windows 10: the virtual display attaches and
    /// streams on some PCs. With the driver there, Second screen starts as on
    /// Windows 11, with no Windows 10 notice, and its summary names no
    /// fallback.
    #[test]
    fn on_windows_10_with_the_driver_a_second_screen_that_attaches_streams() {
        let path = temp_file("windows-10-attaches");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        note_windows(&shared, Some(19045), false, true);
        assert!(!windows_unsupported(&shared));
        connect_viewer(&shared);
        let driver = Windows10::new(start, Start::Attaches);
        let (fallback, log, step) = summary_fallback(&shared, || {
            note_connected(&shared, start);
            assert_eq!(next_step(&shared, start), Step::Attach);
            attach(&shared, &driver, ATTACH_TIMEOUT);
            next_step(&shared, driver.now())
        });
        assert_eq!(step, Step::Switch, "onto the second screen");
        assert_eq!(fallback, None, "{log}");
        assert!(!log.contains(WINDOWS_10), "{log}");
        assert_eq!(driver.display.enables.get(), 1);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert_eq!(remembered_failure(&shared), None);
        assert!(!windows_unsupported(&shared) && !windows_notice(&shared, driver.now()));
        assert!(!exists(&path), "nothing saved");
    }

    /// Windows 10 with the driver, and a start that fails: no monitor (after
    /// #233's short wait), an attach timeout, or a failed Enable. The
    /// summary names what 0.3.4 named, and the connection mirrors with the
    /// Windows 10 notices on the PC and the iPad. Later connections mirror at
    /// once with them, without an Enable or a wait, and with a `remembered`
    /// summary and no new fallback line, until 0.3.4 would have tried again:
    /// once the wait for a saved failure is over, or, after a failed Enable,
    /// which 0.3.4 saved for no later wait, at Try again. A display that then
    /// attaches streams with no notice: some Windows 10 PCs attach at times.
    #[test]
    fn on_windows_10_a_failed_start_mirrors_until_it_is_tried_again() {
        for (how, reason, saved) in [
            (Start::NoMonitor, "attach_timeout", true),
            (Start::TimesOut, "attach_timeout", true),
            (Start::EnableFails, "enable_failed", false),
        ] {
            let path = temp_file("windows-10-fails");
            let (memory, start) = app_run(&path, Duration::ZERO);
            let shared = second_screen_with(memory);
            note_windows(&shared, Some(19045), false, true);
            connect_viewer(&shared);
            // No monitor is what Windows 10 does: no more specific cause.
            let driver = match how {
                Start::NoMonitor => {
                    Windows10::new(start, how).reporting(&shared, VddProblem::NoDisplay)
                }
                _ => Windows10::new(start, how),
            };
            let (fallback, log, ()) = summary_fallback(&shared, || {
                note_connected(&shared, start);
                assert_eq!(next_step(&shared, start), Step::Attach, "{how:?}");
                attach(&shared, &driver, ATTACH_TIMEOUT);
            });
            assert_eq!(fallback, Some(reason), "{how:?}: {log}");
            assert!(
                log.contains(&format!("second_screen_fallback=\"{reason}\""))
                    || log.contains(&format!("second_screen_fallback={reason}")),
                "{how:?}: the failure's own line, as in 0.3.4: {log}"
            );
            assert!(
                log.contains("couldn't start on Windows 10"),
                "{how:?}: {log}"
            );
            assert_eq!(driver.display.enables.get(), 1, "{how:?}");
            let failed = driver.now();
            let waited = failed - start;
            match how {
                Start::NoMonitor => assert!(waited < ATTACH_TIMEOUT, "{waited:?}"),
                Start::TimesOut => assert!(waited >= ATTACH_TIMEOUT, "{waited:?}"),
                _ => {}
            }
            let status = if saved {
                VddStatus::Failed
            } else {
                VddStatus::TaskFailed
            };
            assert_eq!(*shared.vdd_status.lock(), status, "{how:?}: as in 0.3.4");
            assert_eq!(saved_failure(&path), saved, "{how:?}: as in 0.3.4");
            assert_eq!(notice_failure(&shared), Some(WINDOWS_10_FAILED), "{how:?}");
            assert!(windows_unsupported(&shared), "{how:?}");
            assert!(
                windows_notice(&shared, failed),
                "{how:?}: the iPad's notice"
            );
            assert!(!windows_notice(&shared, failed + WINDOWS_10_IPAD_NOTICE));
            let generation =
                crate::supervisor::CURRENT_GENERATION.load(std::sync::atomic::Ordering::SeqCst);
            assert_eq!(
                crate::capture::tests::reconcile_virtual_display(
                    &CaptureTarget::VirtualExtended,
                    &shared,
                    generation
                ),
                Some(CaptureTarget::PrimaryAuto),
                "{how:?}: the mirror"
            );

            // The next connection, within 0.3.4's first wait of an hour: the
            // mirror at once, with the notices and no new fallback.
            let soon = failed + Duration::from_secs(30 * 60);
            let (fallback, log, step) = summary_fallback(&shared, || {
                reconnect(&shared, soon);
                next_step(&shared, soon)
            });
            assert_eq!(step, Step::Nothing, "{how:?}");
            assert_eq!(fallback, Some("remembered"), "{how:?}");
            assert!(
                log.contains("Second screen held: needs Windows 11")
                    && log.contains("start_failed")
                    && !log.contains("second_screen_fallback"),
                "{how:?}: {log}"
            );
            assert!(windows_notice(&shared, soon), "{how:?}");
            assert_eq!(driver.display.enables.get(), 1, "{how:?}: no Enable");

            // Once 0.3.4 would try again, the second screen is tried, and
            // streams.
            let later = failed + hours(2);
            reconnect(&shared, later);
            if !saved {
                assert_eq!(next_step(&shared, later), Step::Nothing, "{how:?}");
                shared.retry_second_screen();
            }
            assert_eq!(next_step(&shared, later), Step::Attach, "{how:?}");
            assert!(!windows_unsupported(&shared), "{how:?}");
            let driver = Windows10::new(later, Start::Attaches);
            attach(&shared, &driver, ATTACH_TIMEOUT);
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Active, "{how:?}");
            assert_eq!(notice_failure(&shared), None, "{how:?}");
            assert!(!windows_unsupported(&shared) && !windows_notice(&shared, driver.now()));
            if exists(&path) {
                remove_folder(&path);
            }
        }
    }

    /// Whether `path` holds a saved failure.
    fn saved_failure(path: &Path) -> bool {
        exists(path) && !saved(path)["failure"].is_null()
    }

    /// Windows 10 with the driver: Try again, during the wait after a
    /// failed start, tries the second screen at once, as in 0.3.4.
    #[test]
    fn on_windows_10_try_again_tries_a_failed_second_screen_at_once() {
        let path = temp_file("windows-10-try-again");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        note_windows(&shared, Some(19045), false, true);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let driver = Windows10::new(start, Start::TimesOut);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(notice_failure(&shared), Some(WINDOWS_10_FAILED));
        assert!(
            retries_later(&shared),
            "the notice says it tries again later"
        );
        shared.retry_second_screen();
        assert!(!windows_unsupported(&shared), "Settings no longer say so");
        let now = driver.now() + secs(1);
        assert_eq!(next_step(&shared, now), Step::Attach);
        let driver = Windows10::new(now, Start::Attaches);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert!(!windows_notice(&shared, driver.now()));
        if exists(&path) {
            remove_folder(&path);
        }
    }

    /// Windows 10 with the driver, while Windows won't let EternalMonitor
    /// mirror the screen: an attach timeout is not held, so the next
    /// connection tries the second screen again, as in 0.3.4.
    #[test]
    fn on_windows_10_a_failure_while_the_mirror_is_blocked_is_tried_again() {
        let path = temp_file("windows-10-blocked");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        note_windows(&shared, Some(19045), false, true);
        refuse_moved_mirror(&shared);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let driver = Windows10::new(start, Start::NoMonitor);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert!(!windows_unsupported(&shared));
        assert_ne!(notice_failure(&shared), Some(WINDOWS_10_FAILED));
        let later = driver.now() + Duration::from_secs(60);
        reconnect(&shared, later);
        assert_eq!(next_step(&shared, later), Step::Attach);
    }

    /// Review r1 of #260: Windows 10 with the driver, while Windows won't
    /// let EternalMonitor mirror the screen, and the Enable fails. No
    /// Windows 10 hold: the failure stays the one 0.3.4 showed, with its
    /// notice and Try again, which tries the second screen at once.
    #[test]
    fn on_windows_10_an_enable_failure_while_the_mirror_is_blocked_is_not_held() {
        let path = temp_file("windows-10-blocked-enable");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        note_windows(&shared, Some(19045), false, true);
        refuse_moved_mirror(&shared);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let driver = Windows10::new(start, Start::EnableFails);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::TaskFailed);
        assert_eq!(notice_failure(&shared), Some("enable_failed"));
        assert!(!windows_unsupported(&shared));
        assert!(!windows_notice(&shared, driver.now()));
        shared.retry_second_screen();
        let later = driver.now() + Duration::from_secs(60);
        assert_eq!(next_step(&shared, later), Step::Attach);
    }

    /// Review r2 of #260: Choosing another mode after a failed start on
    /// Windows 10 ends the hold with the rest of the state: Settings and the
    /// home page no longer say Second screen needs Windows 11, and choosing
    /// Second screen again tries it at once, as in 0.3.4.
    #[test]
    fn on_windows_10_choosing_second_screen_again_tries_a_failed_start_at_once() {
        let path = temp_file("windows-10-chosen-again");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        note_windows(&shared, Some(19045), false, true);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let driver = Windows10::new(start, Start::TimesOut);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert!(windows_unsupported(&shared));
        let now = driver.now() + secs(1);
        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
        assert_eq!(next_step(&shared, now), Step::Nothing);
        assert!(!windows_unsupported(&shared), "Settings no longer say so");
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        *shared.vdd_status.lock() = VddStatus::WaitingForClient;
        assert_eq!(next_step(&shared, now), Step::Attach, "chosen again");
        assert!(!windows_notice(&shared, now));
        let driver = Windows10::new(now, Start::Attaches);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        if exists(&path) {
            remove_folder(&path);
        }
    }

    /// Review r2 of #260: a failed start on Windows 10 whose device or
    /// driver tasks name a more specific cause than Windows 10 keeps what it
    /// has on Windows 11: no Windows 10 hold, no iPad notice, the failure
    /// 0.3.4 kept (and its notice on the PC), and after Windows kept the
    /// desktop off the second screen, the longer wait for Extend at the next
    /// try. Review r3: the tasks' health is the test's own, not the app's.
    #[test]
    fn on_windows_10_a_failed_start_with_a_known_cause_keeps_its_own_handling() {
        use crate::vdd::VddTaskHealth::{NotResponding, Ok as Healthy, TasksMissing};
        const SHORT: Duration = Duration::from_secs(5);
        for (how, problem, health, reason) in [
            (
                Start::TimesOut,
                Some(VddProblem::NotExtended),
                Healthy,
                "attach_timeout",
            ),
            (
                Start::TimesOut,
                Some(VddProblem::DriverError(None)),
                Healthy,
                "attach_timeout",
            ),
            (Start::TimesOut, None, NotResponding, "attach_timeout"),
            (
                Start::EnableFails,
                Some(VddProblem::NotInstalled),
                Healthy,
                "enable_failed",
            ),
            (
                Start::EnableFails,
                Some(VddProblem::SignatureBlocked),
                Healthy,
                "enable_failed",
            ),
            (
                Start::EnableFails,
                Some(VddProblem::DriverError(Some(43))),
                Healthy,
                "enable_failed",
            ),
            (Start::EnableFails, None, TasksMissing, "enable_failed"),
        ] {
            let case = format!("{how:?} {problem:?} {health:?}");
            let path = temp_file("windows-10-cause");
            let (memory, start) = app_run(&path, Duration::ZERO);
            let shared = second_screen_with(memory);
            note_windows(&shared, Some(19045), false, true);
            set_task_health(&shared, health);
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, start), Step::Attach);
            let driver = match problem {
                Some(problem) => Windows10::new(start, how).reporting(&shared, problem),
                None => Windows10::new(start, how),
            };
            let (fallback, log, ()) = summary_fallback(&shared, || {
                attach(&shared, &driver, SHORT);
            });
            assert_eq!(fallback, Some(reason), "{case}: {log}");
            assert!(!log.contains("Windows 10"), "{case}: {log}");
            assert_eq!(notice_failure(&shared), Some(reason), "{case}");
            assert_eq!(*shared.vdd_problem.lock(), problem);
            assert!(!windows_unsupported(&shared), "{case}");
            assert!(!windows_notice(&shared, driver.now()), "{case}: iPad");
            if problem == Some(VddProblem::NotExtended) {
                // The next try, once the saved wait is over, gives the user
                // time to choose Extend.
                let later = driver.now() + hours(2);
                reconnect(&shared, later);
                assert_eq!(next_step(&shared, later), Step::Attach);
                let driver = Windows10::new(later, Start::TimesOut);
                attach(&shared, &driver, SHORT);
                assert!(driver.now() - later >= EXTEND_TIMEOUT, "waits for Extend");
            }
            if exists(&path) {
                remove_folder(&path);
            }
        }
    }

    /// Review r3 of #260: a failed start on Windows 10 with no cause known
    /// at first, then a more specific one: the driver tasks stop responding
    /// or go missing, or the device names a problem. The hold ends as if the
    /// cause had been known at the failure: no Windows 10 text or iPad
    /// notice, the failure 0.3.4 kept, its own handling at the next
    /// connection (and the longer wait for Extend), with a fallback line as
    /// in 0.3.4. A device that ran with no screen is no such cause.
    #[test]
    fn on_windows_10_a_cause_found_later_ends_the_windows_10_hold() {
        use crate::vdd::VddTaskHealth::{NotResponding, Ok as Healthy, TasksMissing};
        const SHORT: Duration = Duration::from_secs(5);
        for (problem, health, ends) in [
            (None, NotResponding, true),
            (None, TasksMissing, true),
            (Some(VddProblem::NotExtended), Healthy, true),
            (Some(VddProblem::NotInstalled), Healthy, true),
            (Some(VddProblem::SignatureBlocked), Healthy, true),
            (Some(VddProblem::DriverError(Some(43))), Healthy, true),
            (Some(VddProblem::NoDisplay), Healthy, false),
        ] {
            let case = format!("{problem:?} {health:?}");
            let path = temp_file("windows-10-later");
            let (memory, start) = app_run(&path, Duration::ZERO);
            let shared = second_screen_with(memory);
            note_windows(&shared, Some(19045), false, true);
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, start), Step::Attach);
            let driver = Windows10::new(start, Start::TimesOut);
            attach(&shared, &driver, SHORT);
            let failed = driver.now();
            assert_eq!(notice_failure(&shared), Some(WINDOWS_10_FAILED), "{case}");
            assert!(windows_unsupported(&shared) && windows_notice(&shared, failed));

            *shared.vdd_problem.lock() = problem;
            set_task_health(&shared, health);
            assert_eq!(windows_unsupported(&shared), !ends, "{case}");
            assert_eq!(windows_notice(&shared, failed), !ends, "{case}: iPad");
            let failure = if ends {
                "attach_timeout"
            } else {
                WINDOWS_10_FAILED
            };
            assert_eq!(notice_failure(&shared), Some(failure), "{case}");
            if !ends {
                remove_folder(&path);
                continue;
            }
            // Health back to normal changes nothing: the cause was found.
            set_task_health(&shared, Healthy);
            assert!(!windows_unsupported(&shared), "{case}");

            // A connection within 0.3.4's wait: its hold, line and notice.
            let soon = failed + Duration::from_secs(30 * 60);
            let (fallback, log, step) = summary_fallback(&shared, || {
                reconnect(&shared, soon);
                next_step(&shared, soon)
            });
            assert_eq!(step, Step::Nothing, "{case}");
            assert_eq!(fallback, Some("remembered"), "{case}");
            assert!(
                log.contains("second_screen_fallback") && !log.contains("needs Windows 11"),
                "{case}: as in 0.3.4: {log}"
            );
            assert!(!windows_notice(&shared, soon), "{case}");
            if problem == Some(VddProblem::NotExtended) {
                let later = failed + hours(2);
                reconnect(&shared, later);
                assert_eq!(next_step(&shared, later), Step::Attach);
                let driver = Windows10::new(later, Start::TimesOut);
                attach(&shared, &driver, SHORT);
                assert!(driver.now() - later >= EXTEND_TIMEOUT, "waits for Extend");
            }
            if exists(&path) {
                remove_folder(&path);
            }
        }
    }

    /// Review r2 of #260: on Windows 11 a failed Enable reads nothing more
    /// than on the candidate: with a refused mirror on record and no fresh
    /// display facts, it logs no mirror decision, and keeps the failure.
    #[test]
    fn on_windows_11_a_failed_enable_reads_no_mirror_state() {
        let path = temp_file("windows-11-enable");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        note_windows(&shared, Some(26200), false, true);
        refuse_moved_mirror(&shared);
        set_facts(&shared, None);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let driver = Windows10::new(start, Start::EnableFails);
        let (log, ()) = logs(|| attach(&shared, &driver, ATTACH_TIMEOUT));
        assert!(
            !log.contains("Windows refused the mirror before"),
            "no mirror decision: {log}"
        );
        assert!(
            log.contains("Virtual display could not be enabled"),
            "{log}"
        );
        assert_eq!(*shared.vdd_status.lock(), VddStatus::TaskFailed);
        assert_eq!(notice_failure(&shared), Some("enable_failed"));
        assert!(!windows_unsupported(&shared) && !windows_notice(&shared, driver.now()));
    }

    /// The manifest names this PC: Second screen sessions start in the
    /// mirror with the usual notice, and Try again works and is kept for
    /// this PC's cards, through driver and Windows updates.
    #[test]
    fn a_manifest_rule_mirrors_until_try_again_overrides_it() {
        let path = temp_file("rule");
        let (memory, start) = ruled_run(&path, Duration::ZERO, true);
        assert_eq!(
            memory.hold(start),
            None,
            "nothing saved before a connection"
        );
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        note_connected(&shared, start);
        assert_eq!(next_step(&shared, start), Step::Nothing, "no Enable");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert_eq!(remembered_failure(&shared), Some("hardware_rule"));
        assert!(retries_later(&shared));
        assert_eq!(saved(&path)["failure"]["reason"], "hardware_rule");
        assert_eq!(saved(&path)["failure"]["failures"], 1);

        // The next app run holds the same way, without saving it again.
        let (memory, start) = ruled_run(&path, Duration::from_secs(60), true);
        assert_eq!(memory.hold(start).map(|h| h.reason), Some("hardware_rule"));
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Nothing);
        assert_eq!(saved(&path)["failure"]["failures"], 1);

        shared.retry_second_screen();
        assert_eq!(next_step(&shared, start), Step::Attach, "Try again works");
        assert!(!exists(&path));
        assert!(exists(&rule_file(&path)));
        // Later app runs try it, after a driver update too.
        let (memory, start) = ruled_run(&path, Duration::from_secs(120), true);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        let mut updated = laptop();
        updated.graphics[1] = "NVIDIA GeForce RTX 3050 Laptop GPU 32.0.15.6099".into();
        let at = Instant::now();
        let mut memory = Memory::load(path.clone(), updated, T0 + 180, at);
        memory.set_rule(true, rule_file(&path));
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, at), Step::Attach);
        // A failure now is a real one, remembered as usual.
        attach(&shared, &NeverAttaches::new(at), ATTACH_TIMEOUT);
        assert_eq!(saved(&path)["failure"]["reason"], "attach_timeout");
        remove_folder(&path);
    }

    /// The rule's failure waits like any other, and a picture after the
    /// wait overrides the rule.
    #[test]
    fn a_manifest_rule_is_tried_after_the_wait_and_a_picture_overrides_it() {
        let path = temp_file("rule-wait");
        let (memory, start) = ruled_run(&path, Duration::ZERO, true);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Nothing);
        let later = start + hours(1);
        reconnect(&shared, later);
        assert_eq!(next_step(&shared, later), Step::Attach);
        note_attached(&shared, "virtual".to_string());
        assert_eq!(next_step(&shared, later), Step::Switch);
        start_proving(&shared, 1, later);
        note_image(&shared, 1);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert!(!exists(&path) && exists(&rule_file(&path)));
        let (memory, start) = ruled_run(&path, hours(2), true);
        assert_eq!(memory.hold(start), None);
        assert!(!memory.saved());
        remove_folder(&path);
    }

    /// Mirror mode never sees the rule. Switching to another mode and back
    /// tries the second screen, as after any failure.
    #[test]
    fn a_manifest_rule_never_touches_mirror_mode() {
        let path = temp_file("rule-mirror");
        let (memory, start) = ruled_run(&path, Duration::ZERO, true);
        let shared = second_screen_with(memory);
        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
        connect_viewer(&shared);
        for tick in 0..10 {
            assert_eq!(next_step(&shared, start + secs(tick)), Step::Nothing);
        }
        assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
        assert!(!exists(&path), "nothing saved in Mirror mode");
        assert_eq!(remembered_failure(&shared), None);
        // Second screen is still offered; choosing it applies the rule.
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        assert_eq!(next_step(&shared, start), Step::Nothing);
        assert_eq!(remembered_failure(&shared), Some("hardware_rule"));
        // Another mode forgets it; back in Second screen it is tried.
        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
        assert_eq!(next_step(&shared, start), Step::Nothing);
        assert!(!exists(&path));
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        *shared.vdd_status.lock() = VddStatus::WaitingForClient;
        assert_eq!(next_step(&shared, start), Step::Attach);
        assert!(!exists(&rule_file(&path)), "no override without a try");
    }

    /// A PC the manifest doesn't name is tried as before, and a failure
    /// saved for a rule the manifest dropped is forgotten at once.
    #[test]
    fn without_a_rule_the_second_screen_is_tried() {
        let path = temp_file("rule-dropped");
        let (memory, start) = ruled_run(&path, Duration::ZERO, false);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);

        let (mut memory, start) = ruled_run(&path, Duration::ZERO, true);
        assert!(memory.hold_for_rule(start).is_some());
        assert_eq!(saved(&path)["failure"]["reason"], "hardware_rule");
        let (memory, start) = ruled_run(&path, Duration::from_secs(60), false);
        assert_eq!(memory.hold(start), None);
        assert!(!memory.saved() && !exists(&path));
        // A real failure stays when the manifest has no rule.
        let (mut memory, start) = ruled_run(&path, Duration::ZERO, false);
        memory.note_failure("no_frames", start).unwrap();
        let (memory, start) = ruled_run(&path, Duration::from_secs(60), false);
        assert_eq!(memory.hold(start).map(|h| h.reason), Some("no_frames"));
        remove_folder(&path);
    }

    /// Review round 2: a PC streaming Second screen fine was moved to the
    /// mirror by a rule fetched later. A picture now exempts its cards from
    /// every rule, whether or not one matched then.
    #[test]
    fn a_pc_where_the_second_screen_worked_is_exempt_from_later_rules() {
        let path = temp_file("rule-worked");
        let (memory, start) = ruled_run(&path, Duration::ZERO, false);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        note_attached(&shared, "virtual".to_string());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 1, start);
        note_image(&shared, 1);
        assert!(exists(&rule_file(&path)), "recorded without a rule");
        // A rule naming this PC arrives with the next check.
        let (memory, start) = ruled_run(&path, hours(24), true);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        assert_eq!(remembered_failure(&shared), None);
        assert!(!exists(&path));
        // Without manifest rules at all (unit tests, off Windows) nothing is
        // recorded.
        let other = temp_file("rule-none");
        let (mut memory, start) = app_run(&other, Duration::ZERO);
        memory.forget(start, true);
        assert!(!exists(&rule_file(&other)));
        remove_folder(&path);
    }

    /// #108 round 5 with a rule: the rule's failure, tried after its wait,
    /// fails for a reason that passes. This app run mirrors until Try again,
    /// as after any such failure, the rule isn't saved again, and Try again
    /// exempts the PC.
    #[test]
    fn a_rule_failure_excused_after_its_wait_mirrors_until_try_again() {
        use super::super::{note_capture_error, note_interruption};
        let path = temp_file("rule-excused");
        let (mut memory, start) = ruled_run(&path, Duration::ZERO, true);
        assert!(memory.hold_for_rule(start).is_some());
        let (memory, start) = ruled_run(&path, hours(2), true);
        assert!(memory.saved() && memory.hold(start).is_none());
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        note_attached(&shared, "virtual".to_string());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 1, start);
        note_interruption(&shared, 1);
        note_capture_error(&shared, 1);
        assert_eq!(
            next_step(&shared, start + secs(1)),
            Step::Fallback("duplication_failed")
        );
        for minute in 1..=90 {
            let now = start + Duration::from_secs(60 * minute);
            reconnect(&shared, now);
            assert_eq!(next_step(&shared, now), Step::Nothing, "minute {minute}");
        }
        assert_eq!(saved(&path)["failure"]["reason"], "hardware_rule");
        assert_eq!(saved(&path)["failure"]["failures"], 1);
        shared.retry_second_screen();
        assert_eq!(next_step(&shared, start + hours(2)), Step::Attach);
        assert!(!exists(&path) && exists(&rule_file(&path)));
        let (memory, start) = ruled_run(&path, hours(3), true);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        remove_folder(&path);
    }

    fn locked_state(path: &Path, data: &[u8]) -> std::io::Result<()> {
        if path.file_name() == Some(std::ffi::OsStr::new(FILE_NAME)) {
            Err(std::io::Error::other("sharing violation"))
        } else {
            replace_file(path, data)
        }
    }

    /// Review round 2: Try again saved the exemption, but a locked state
    /// file kept the rule's failure, so a restart within the hour mirrored
    /// again. The exemption wins over it at load, and the failure is
    /// cleared as any forgotten one is, in this app run even if the file
    /// can't be.
    #[test]
    fn an_exemption_wins_over_a_rule_failure_the_file_kept() {
        let path = temp_file("rule-locked");
        let (memory, start) = ruled_run(&path, Duration::ZERO, true);
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Nothing);
        written(&path);
        shared
            .second_screen
            .lock()
            .memory
            .store
            .as_mut()
            .unwrap()
            .io = Io {
            remove: locked,
            replace: locked_state,
            overwrite: locked_write,
        };
        shared.retry_second_screen();
        assert!(exists(&rule_file(&path)));
        assert_eq!(saved(&path)["failure"]["reason"], "hardware_rule", "kept");

        // Restarted ten minutes later, with the file still locked.
        let (mut memory, start) = app_run(&path, Duration::from_secs(600));
        assert_eq!(memory.hold(start).map(|h| h.reason), Some("hardware_rule"));
        memory.store.as_mut().unwrap().io = Io {
            remove: locked,
            replace: locked_state,
            overwrite: locked_write,
        };
        memory.set_rule(true, rule_file(&path));
        assert_eq!(memory.hold(start), None);
        assert!(!memory.saved() && uncleared(&memory).is_some());
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        // Unlocked, the next app run clears it from the file.
        let (memory, start) = ruled_run(&path, Duration::from_secs(700), true);
        assert_eq!(memory.hold(start), None);
        assert!(!memory.saved() && !exists(&path));
        remove_folder(&path);
    }

    /// An override that can't be read is no override; one that can't be
    /// written still holds for this app run.
    #[test]
    fn an_unreadable_rule_override_is_ignored() {
        let path = temp_file("rule-corrupt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for content in [
            "",
            "{",
            r#"{"format":2,"cards":[]}"#,
            r#"{"format":1,"cards":["Other GPU"]}"#,
        ] {
            std::fs::write(rule_file(&path), content).unwrap();
            let (mut memory, start) = ruled_run(&path, Duration::ZERO, true);
            assert!(memory.hold_for_rule(start).is_some(), "{content}");
            assert!(memory.forget(start, false));
        }
        let (mut memory, start) = ruled_run(&path, Duration::ZERO, true);
        memory.store.as_mut().unwrap().io = Io {
            remove: Io::FILES.remove,
            replace: locked_write,
            overwrite: locked_write,
        };
        assert!(memory.hold_for_rule(start).is_some(), "this app run holds");
        memory.forget(start, true);
        assert_eq!(memory.hold_for_rule(start), None, "this app run tries it");
        let (mut memory, start) = ruled_run(&path, Duration::ZERO, true);
        assert!(
            memory.hold_for_rule(start).is_some(),
            "the next one holds again"
        );
        remove_folder(&path);
    }

    /// Unit tests and builds off Windows have no store: nothing is held,
    /// saved or written, as in 0.3.3.
    #[test]
    fn without_a_store_nothing_is_saved() {
        let mut memory = Memory::default();
        let now = Instant::now();
        assert_eq!(memory.note_failure("attach_timeout", now), None);
        assert_eq!(memory.hold(now), None);
        assert!(!memory.saved() && !memory.forget(now, true));
    }

    /// Disks as slow as a test wants, one per test folder: each write there
    /// waits until the test opens its gate.
    #[derive(Default)]
    struct Gate {
        /// Writes that reached the gate, and whether it is open.
        state: Mutex<(u32, bool)>,
        changed: Condvar,
    }

    static GATES: Mutex<Vec<(PathBuf, Arc<Gate>)>> = Mutex::new(Vec::new());

    fn gate(path: &Path) -> Arc<Gate> {
        let dir = path.parent().unwrap();
        let mut gates = GATES.lock();
        if let Some((_, gate)) = gates.iter().find(|(gated, _)| gated == dir) {
            return Arc::clone(gate);
        }
        let gate = Arc::new(Gate::default());
        gates.push((dir.to_path_buf(), Arc::clone(&gate)));
        gate
    }

    impl Gate {
        fn pass(&self) {
            let mut state = self.state.lock();
            state.0 += 1;
            self.changed.notify_all();
            while !state.1 {
                self.changed.wait(&mut state);
            }
        }

        /// Wait for a write to reach the gate. Whether one did.
        fn reached(&self) -> bool {
            let deadline = Instant::now() + DISK_WAIT;
            let mut state = self.state.lock();
            while state.0 == 0 {
                if self.changed.wait_until(&mut state, deadline).timed_out() {
                    return state.0 > 0;
                }
            }
            true
        }

        fn writes(&self) -> u32 {
            self.state.lock().0
        }

        fn open(&self) {
            self.state.lock().1 = true;
            self.changed.notify_all();
        }
    }

    /// Opens the gate however the test ends, so a thread stuck at it ends.
    struct Opens(Arc<Gate>);

    impl Drop for Opens {
        fn drop(&mut self) {
            self.0.open();
        }
    }

    fn slow_remove(path: &Path) -> std::io::Result<()> {
        gate(path).pass();
        remove_file(path)
    }

    fn slow_replace(path: &Path, data: &[u8]) -> std::io::Result<()> {
        gate(path).pass();
        replace_file(path, data)
    }

    fn slow_overwrite(path: &Path, data: &[u8]) -> std::io::Result<()> {
        gate(path).pass();
        overwrite_file(path, data)
    }

    const SLOW: Io = Io {
        remove: slow_remove,
        replace: slow_replace,
        overwrite: slow_overwrite,
    };

    fn slow_disk(shared: &SharedControl) {
        shared
            .second_screen
            .lock()
            .memory
            .store
            .as_mut()
            .unwrap()
            .io = SLOW;
    }

    /// While the save `act` asks for waits on a disk that doesn't answer,
    /// `act` returns, the transport's locks are free at once, and `meanwhile`
    /// runs. Then the disk answers.
    fn never_waits_for_the_disk(
        site: &str,
        path: &Path,
        shared: &SharedControl,
        act: impl FnOnce() + Send,
        meanwhile: impl FnOnce(),
    ) {
        let gate = gate(path);
        std::thread::scope(|scope| {
            // Inside the scope, so a failed assertion opens it before the
            // scope joins the thread stuck at it.
            let _opens = Opens(Arc::clone(&gate));
            let acting = scope.spawn(act);
            assert!(gate.reached(), "{site}: nothing saved");
            let asked = Instant::now();
            let status = shared.vdd_status.try_lock_for(Duration::from_secs(1));
            let state = shared.second_screen.try_lock_for(Duration::from_secs(1));
            let waited = asked.elapsed();
            assert!(
                status.is_some() && state.is_some(),
                "{site}: the transport's locks are held while the file is written"
            );
            drop((state, status));
            assert!(
                waited < Duration::from_millis(250),
                "{site}: {waited:?} for the locks"
            );
            let deadline = Instant::now() + Duration::from_secs(1);
            while !acting.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(acting.is_finished(), "{site}: waits for the file");
            meanwhile();
        });
        written(path);
    }

    /// Found on a PC whose app data sits on a spinning disk: saving the
    /// attach timeout took 3.1 s under the locks the transport takes at
    /// every pass, so nothing went out and the iPad dropped the mirror the
    /// fallback was there to keep. The fallback now mirrors while the disk
    /// is still busy.
    #[test]
    fn a_slow_disk_never_holds_up_the_attach_timeout_fallback() {
        let path = temp_file("slow-attach");
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        slow_disk(&shared);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start), Step::Attach);
        never_waits_for_the_disk(
            "attach timeout",
            &path,
            &shared,
            || attach(&shared, &NeverAttaches::new(start), ATTACH_TIMEOUT),
            || {
                assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
                assert_eq!(remembered_failure(&shared), Some("attach_timeout"));
                assert!(retries_later(&shared));
                assert!(shared.client_connected(), "the iPad stays");
                let later = start + Duration::from_secs(60);
                assert_eq!(next_step(&shared, later), Step::Nothing, "the mirror");
                reconnect(&shared, later);
                assert_eq!(next_step(&shared, later), Step::Nothing);
            },
        );
        assert_eq!(saved(&path)["failure"]["reason"], "attach_timeout");
        remove_folder(&path);
    }

    /// A second screen without a picture fails at the transport's pass, or
    /// when the next capture generation starts.
    #[test]
    fn a_slow_disk_never_holds_up_a_failed_proof() {
        use super::super::take_unproven;
        for site in ["transport pass", "next capture generation"] {
            let path = temp_file("slow-proof");
            let (shared, start) = proving_second_screen(&path);
            slow_disk(&shared);
            let end = start + PROVE_TIMEOUT;
            never_waits_for_the_disk(
                site,
                &path,
                &shared,
                || match site {
                    "transport pass" => {
                        assert_eq!(next_step(&shared, end), Step::Fallback("no_frames"))
                    }
                    _ => assert_eq!(take_unproven(&shared, end), Some("no_frames")),
                },
                || assert_eq!(remembered_failure(&shared), Some("no_frames")),
            );
            assert_eq!(saved(&path)["failure"]["reason"], "no_frames", "{site}");
            remove_folder(&path);
        }
    }

    /// A manifest rule's failure is saved at the transport's pass.
    #[test]
    fn a_slow_disk_never_holds_up_a_manifest_rule() {
        let path = temp_file("slow-rule");
        let (memory, start) = ruled_run(&path, Duration::ZERO, true);
        let shared = second_screen_with(memory);
        slow_disk(&shared);
        connect_viewer(&shared);
        never_waits_for_the_disk(
            "manifest rule",
            &path,
            &shared,
            || assert_eq!(next_step(&shared, start), Step::Nothing),
            || assert_eq!(remembered_failure(&shared), Some("hardware_rule")),
        );
        assert_eq!(saved(&path)["failure"]["reason"], "hardware_rule");
        remove_folder(&path);
    }

    /// Forgetting a saved failure: a picture (capture's thread), Try again
    /// (the window), another mode and the paced retry of a clear that failed
    /// (the transport's pass).
    #[test]
    fn a_slow_disk_never_holds_up_forgetting_a_failure() {
        for site in ["picture", "try again", "another mode", "paced retry"] {
            let path = temp_file("slow-forget");
            let (mut memory, start) = app_run(&path, Duration::ZERO);
            memory.note_failure("no_frames", start).unwrap();
            written(&path);
            let (mut memory, start) = ruled_run(&path, hours(2), false);
            if site == "paced retry" {
                memory.store.as_mut().unwrap().io = Io {
                    remove: locked,
                    replace: locked_write,
                    overwrite: locked_write,
                };
                assert!(memory.forget(start, false));
                assert!(uncleared(&memory).is_some());
            }
            let shared = second_screen_with(memory);
            connect_viewer(&shared);
            if site == "picture" {
                assert_eq!(next_step(&shared, start), Step::Attach);
                note_attached(&shared, "virtual".to_string());
                assert_eq!(next_step(&shared, start), Step::Switch);
                start_proving(&shared, 1, start);
            }
            slow_disk(&shared);
            never_waits_for_the_disk(
                site,
                &path,
                &shared,
                || match site {
                    "picture" => note_image(&shared, 1),
                    "try again" => shared.retry_second_screen(),
                    "another mode" => {
                        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
                        assert_eq!(next_step(&shared, start), Step::Nothing);
                    }
                    _ => assert_eq!(next_step(&shared, start + CLEAR_RETRY), Step::Attach),
                },
                || assert!(!shared.second_screen.lock().memory.saved(), "{site}"),
            );
            assert!(!exists(&path), "{site}");
            remove_folder(&path);
        }
    }

    /// Saves made while the disk is still busy with an earlier one: the
    /// file ends with the last state, and one replaced before it was
    /// written is never written.
    #[test]
    fn the_file_ends_with_the_last_state_saved() {
        let path = temp_file("order");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.store.as_mut().unwrap().io = SLOW;
        let disk = gate(&path);
        let opens = Opens(Arc::clone(&disk));
        memory.note_failure("attach_timeout", start).unwrap();
        assert!(disk.reached());
        assert!(memory.forget(start + secs(1), false));
        memory.note_failure("no_frames", start + secs(2)).unwrap();
        drop(opens);
        assert_eq!(saved(&path)["failure"]["reason"], "no_frames");
        assert_eq!(disk.writes(), 2, "the clear between them is never written");
        let (next, at) = app_run(&path, secs(60));
        assert_eq!(next.hold(at).map(|h| h.reason), Some("no_frames"));
        remove_folder(&path);

        // A failure, then a picture: no failure is left.
        let path = temp_file("order-clear");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.store.as_mut().unwrap().io = SLOW;
        let disk = gate(&path);
        let opens = Opens(Arc::clone(&disk));
        memory.note_failure("attach_timeout", start).unwrap();
        assert!(disk.reached());
        assert!(memory.forget(start + secs(1), true));
        drop(opens);
        assert!(!exists(&path));
        assert!(uncleared(&memory).is_none());
        let (next, at) = app_run(&path, secs(60));
        assert!(!next.saved() && next.hold(at).is_none());
    }

    /// What `act` logs on this thread.
    fn logs<T>(act: impl FnOnce() -> T) -> (String, T) {
        #[derive(Clone)]
        struct Sink(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let sink = Sink(Arc::default());
        let out = Arc::clone(&sink.0);
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || sink.clone())
            .finish();
        crate::logging::prepare_log_capture();
        let value = tracing::subscriber::with_default(subscriber, act);
        let log = String::from_utf8(out.lock().clone()).unwrap();
        (log, value)
    }

    /// The thread each write in a test folder ran on.
    static WRITERS: Mutex<Vec<(PathBuf, std::thread::ThreadId)>> = Mutex::new(Vec::new());

    fn note_writer(path: &Path) {
        let dir = path.parent().unwrap().to_path_buf();
        WRITERS.lock().push((dir, std::thread::current().id()));
    }

    fn noted_remove(path: &Path) -> std::io::Result<()> {
        note_writer(path);
        remove_file(path)
    }

    fn noted_replace(path: &Path, data: &[u8]) -> std::io::Result<()> {
        note_writer(path);
        replace_file(path, data)
    }

    /// One thread, started with the memory, writes every file, however long
    /// it had nothing to write: none is started under the transport's locks.
    #[test]
    fn one_thread_writes_every_save() {
        let path = temp_file("one-writer");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.store.as_mut().unwrap().io = Io {
            remove: noted_remove,
            replace: noted_replace,
            overwrite: overwrite_file,
        };
        for round in 0..3 {
            memory
                .note_failure("attach_timeout", start + secs(round))
                .unwrap();
            written(&path);
            assert!(memory.forget(start + secs(round), true));
            written(&path);
        }
        let dir = path.parent().unwrap();
        let writers: Vec<_> = WRITERS
            .lock()
            .iter()
            .filter(|(written, _)| written == dir)
            .map(|(_, writer)| *writer)
            .collect();
        assert_eq!(writers.len(), 6, "{writers:?}");
        assert!(
            writers.iter().all(|writer| *writer == writers[0]),
            "{writers:?}"
        );
        assert_ne!(writers[0], std::thread::current().id());
        remove_folder(&path);
    }

    thread_local! {
        /// Writer threads started from this test's thread, and how many of
        /// the next ones fail to start.
        static STARTS: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
    }

    fn counted_spawn(write: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
        let (started, failing) = STARTS.get();
        STARTS.set((started + 1, failing.saturating_sub(1)));
        if failing > 0 {
            return Err(std::io::Error::other("no threads left"));
        }
        spawn_writer(write)
    }

    fn starts() -> u32 {
        STARTS.get().0
    }

    /// The first app run, its writer's start counted, with `failing` starts
    /// failing first.
    fn counted_run(path: &Path, failing: u32) -> (Memory, Instant) {
        STARTS.set((0, failing));
        let start = Instant::now();
        let memory = Memory::load_with(path.to_path_buf(), laptop(), T0, start, counted_spawn);
        (memory, start)
    }

    /// The writer starts when the memory loads, before anything is saved.
    /// Remembering and forgetting, under the transport's locks, never start
    /// a thread.
    #[test]
    fn saves_never_start_a_thread() {
        let path = temp_file("no-start");
        let (memory, start) = counted_run(&path, 0);
        assert_eq!(starts(), 1, "started with the memory");
        let shared = second_screen_with(memory);
        connect_viewer(&shared);
        for round in 0..2 {
            let now = start + hours(round);
            assert_eq!(next_step(&shared, now), Step::Attach);
            attach(&shared, &NeverAttaches::new(now), ATTACH_TIMEOUT);
            assert_eq!(saved(&path)["failure"]["reason"], "attach_timeout");
            shared.retry_second_screen();
            assert!(!exists(&path), "Try again forgets it");
        }
        assert_eq!(next_step(&shared, start + hours(2)), Step::Attach);
        attach(&shared, &NeverAttaches::new(start), ATTACH_TIMEOUT);
        assert!(exists(&path));
        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
        assert_eq!(next_step(&shared, start + hours(3)), Step::Nothing);
        assert!(!exists(&path), "another mode forgets it");
        assert_eq!(starts(), 1);
        remove_folder(&path);
    }

    /// The writer's thread could not start when the memory loaded. The
    /// failure is remembered all the same and its file waits; the second
    /// screen worker, which holds no lock between commands, starts the
    /// writer after a wait that grows. The failed start is logged once.
    #[test]
    fn a_writer_that_could_not_start_is_started_by_the_worker() {
        use super::super::run;
        let path = temp_file("no-writer");
        let (log, ()) = logs(|| {
            let (memory, start) = counted_run(&path, 2);
            assert_eq!(starts(), 1);
            let shared = second_screen_with(memory);
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, start), Step::Attach);
            attach(&shared, &NeverAttaches::new(start), ATTACH_TIMEOUT);
            assert_eq!(remembered_failure(&shared), Some("attach_timeout"));
            assert!(retries_later(&shared));
            let worker = NeverAttaches::new(start);
            worker.sleep(Duration::from_millis(900));
            run(&shared, &worker, ATTACH_TIMEOUT, false);
            assert_eq!(starts(), 1, "the first wait is a second");
            worker.sleep(Duration::from_millis(100));
            run(&shared, &worker, ATTACH_TIMEOUT, false);
            assert_eq!(starts(), 2, "tried, and failed again");
            assert!(!Path::exists(&path), "no writer, nothing written");
            worker.sleep(Duration::from_secs(4));
            run(&shared, &worker, ATTACH_TIMEOUT, false);
            assert_eq!(starts(), 2, "the second wait is 5 s");
            worker.sleep(Duration::from_secs(1));
            run(&shared, &worker, ATTACH_TIMEOUT, false);
            assert_eq!(starts(), 3);
            assert_eq!(saved(&path)["failure"]["reason"], "attach_timeout");
            shared.retry_second_screen();
            assert!(!exists(&path));
            run(&shared, &worker, ATTACH_TIMEOUT, false);
            assert_eq!(starts(), 3, "running: never started again");
        });
        let failed = "Could not start saving the second screen record";
        assert_eq!(log.matches(failed).count(), 1, "{log}");
        assert!(
            log.contains("Started saving the second screen record tries=2"),
            "{log}"
        );
        remove_folder(&path);
    }

    /// The writer could not start when the memory loaded, and the second
    /// screen's worker never ran to try again. Quitting, which holds no
    /// lock, starts it once more, and waits for the file.
    #[test]
    fn quitting_starts_a_writer_that_could_not_start() {
        use super::super::finish_saving_within;
        let path = temp_file("quit-late-writer");
        let (memory, start) = counted_run(&path, 1);
        let shared = second_screen_with(memory);
        let hold = shared
            .second_screen
            .lock()
            .memory
            .note_failure("no_frames", start);
        assert!(hold.is_some());
        assert!(!Path::exists(&path));
        assert!(finish_saving_within(&shared, DISK_WAIT));
        assert_eq!(starts(), 2);
        assert_eq!(read(&path).unwrap().unwrap().1, "no_frames");
        remove_folder(&path);
    }

    /// No writer, and it still can't start at quit, on a disk that doesn't
    /// answer: quitting never writes the file itself, which could keep a
    /// windowless process alive for good. It returns within its wait and
    /// logs the save it abandoned.
    #[test]
    fn quitting_without_a_writer_abandons_the_save() {
        use super::super::finish_saving_within;
        let path = temp_file("quit-no-writer");
        let (memory, start) = counted_run(&path, u32::MAX);
        let shared = second_screen_with(memory);
        slow_disk(&shared);
        let gate = gate(&path);
        let hold = shared
            .second_screen
            .lock()
            .memory
            .note_failure("no_frames", start);
        assert!(hold.is_some());
        let wait = secs(2);
        let (log, (written, waited)) = std::thread::scope(|scope| {
            // A write here would wait for the disk until then.
            scope.spawn(|| {
                std::thread::sleep(wait + secs(3));
                gate.open();
            });
            let quitting = Instant::now();
            logs(|| (finish_saving_within(&shared, wait), quitting.elapsed()))
        });
        assert!(!written);
        assert!(waited < wait, "{waited:?}");
        assert_eq!(gate.writes(), 0, "nothing written at quit");
        assert_eq!(starts(), 2, "started once more at quit");
        assert!(
            log.contains("Abandoned a pending save of the second screen record")
                && log.contains("reason=no_writer"),
            "{log}"
        );
        assert!(!Path::exists(&path));
        drop(shared);
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    /// In mirror mode the second screen's worker never runs. The writer
    /// could not start, and moving to the mirror forgets a loaded failure:
    /// its clear waits. The window's update loop, which holds no lock,
    /// starts the writer after the first wait, and the file is cleared.
    #[test]
    fn the_window_starts_a_writer_that_could_not_start() {
        use super::super::retry_saving_at;
        let path = temp_file("window-retry");
        let (mut memory, start) = app_run(&path, Duration::ZERO);
        memory.note_failure("attach_timeout", start).unwrap();
        written(&path);
        drop(memory);
        let (memory, start) = counted_run(&path, 1);
        assert!(memory.saved(), "the failure loaded");
        let shared = second_screen_with(memory);
        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
        assert_eq!(next_step(&shared, start), Step::Nothing);
        assert!(!shared.second_screen.lock().memory.saved());
        assert!(shared.vdd_worker.queue.lock().commands.is_empty());
        assert!(shared.vdd_worker.thread.lock().is_none(), "no worker");
        assert!(Path::exists(&path), "the clear waits");
        retry_saving_at(&shared, start + Duration::from_millis(900));
        assert_eq!(starts(), 1, "the first wait is a second");
        retry_saving_at(&shared, start + secs(1));
        assert_eq!(starts(), 2);
        assert!(!exists(&path), "cleared");
        retry_saving_at(&shared, start + secs(120));
        assert_eq!(starts(), 2, "running: never started again");
        remove_folder(&path);
    }

    /// A failure saved just before quitting, on a disk that answers once
    /// the test opens the gate.
    fn quitting_with_a_stuck_save(name: &str) -> (PathBuf, SharedControl, Arc<Gate>) {
        let path = temp_file(name);
        let (memory, start) = app_run(&path, Duration::ZERO);
        let shared = second_screen_with(memory);
        slow_disk(&shared);
        let gate = gate(&path);
        let hold = shared
            .second_screen
            .lock()
            .memory
            .note_failure("no_frames", start);
        assert!(hold.is_some());
        assert!(gate.reached());
        (path, shared, gate)
    }

    /// mainpc's disk stalled for more than 30 s at times. Quitting, once the
    /// window is gone, waits for a write stuck for 10 s, and the file is in
    /// place when it returns.
    #[test]
    fn quitting_waits_for_a_save_stuck_for_10_s() {
        let (path, shared, gate) = quitting_with_a_stuck_save("quit");
        let _opens = Opens(Arc::clone(&gate));
        let stuck = Duration::from_secs(10);
        let quitting = Instant::now();
        let (log, (waited, landed)) = logs(|| {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(stuck);
                    gate.open();
                });
                super::super::finish_saving(&shared);
                (quitting.elapsed(), read(&path))
            })
        });
        assert!(waited >= stuck, "{waited:?}");
        assert_eq!(landed.unwrap().unwrap().1, "no_frames");
        assert!(
            log.contains("Wrote the second screen record before quitting"),
            "{log}"
        );
        remove_folder(&path);
    }

    /// A write stuck past the quit's wait: quitting returns when the wait
    /// ends, and says the record was left behind.
    #[test]
    fn quitting_gives_up_on_a_save_stuck_past_its_wait() {
        use super::super::finish_saving_within;
        let (path, shared, gate) = quitting_with_a_stuck_save("quit-stuck");
        let opens = Opens(Arc::clone(&gate));
        let wait = Duration::from_millis(300);
        let quitting = Instant::now();
        let (log, written) = logs(|| finish_saving_within(&shared, wait));
        let waited = quitting.elapsed();
        assert!(!written);
        assert!(waited >= wait && waited < secs(5), "{waited:?}");
        assert!(
            log.contains("Abandoned a pending save of the second screen record")
                && log.contains("reason=timeout"),
            "{log}"
        );
        drop(opens);
        assert_eq!(saved(&path)["failure"]["reason"], "no_frames");
        remove_folder(&path);
    }
}
