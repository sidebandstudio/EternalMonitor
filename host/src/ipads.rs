//! The iPads that connect without the v3 transport, and until when this PC
//! takes them.
//!
//! A PC that seals its connections goes on taking iPads whose app is older,
//! until every one it has seen in the last 90 days has moved to v3. Then it
//! stops by itself. A PC that was in use before it kept this list can't know
//! about every iPad yet: it waits 90 days from the first start with the list.
//! 180 days after the first v3 pairing it stops in any case, whoever connects
//! until then, and the window says so once. The switch in Settings stops it
//! sooner, or lets those iPads in again for 30 days. Nothing else does: that
//! it stopped is written down twice, in this list and beside the keys
//! ([`Ipads::beside_the_keys`]), and either is enough.
//!
//! Without a list, the keys say whether this PC has a v3 pairing, and then it
//! has stopped. A start that can't read them stops only for itself.
//!
//! A clock that jumped since the last start decides nothing: what happens
//! until the next start gets its time then.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::vdd_settings::RecordSaver;

/// In the app data folder.
pub const RECORD: &str = "ipads.json";
/// Beside the keys: whether iPads without v3 connect.
const NOTE: &str = "older-apps";
const LET_IN: &str = "let in";
const TURNED_AWAY: &str = "turned away";
const DAY: u64 = 24 * 60 * 60;
const REMEMBERED: u64 = 90 * DAY;
/// From the first v3 pairing to the last day.
const MOVING: u64 = 180 * DAY;
/// And from the switch in Settings.
const LET_IN_AGAIN: u64 = 30 * DAY;
const MAX_IPADS: usize = 64;
/// The window says for this long that an iPad without v3 wants to connect.
const SAID_FOR: u64 = 60 * 60;
/// And for this long that another one does while one is connected.
const BESIDE_FOR: u64 = 5 * 60;
/// "Not now" this often within a day is for every iPad: whoever asks can
/// make up another id each time.
const NOT_NOWS: usize = 2;
/// The id of a device that says none.
const NOBODY: u64 = 0;
/// iPads that move to v3 over Wi-Fi with one token. Whoever comes after them
/// pairs with the code.
pub const FREE_MOVES: u32 = 8;
/// A clock further ahead of the last start than this has jumped.
const YEAR: u64 = 365 * DAY;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Ipad {
    /// The id it sends when it connects.
    id: u64,
    /// When it last connected without v3, in seconds since the Unix epoch, or
    /// [`UNKNOWN`].
    seen: u64,
    /// Its place among the v3 pairings, in hex, since it moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    moved: Option<String>,
}

/// A time the clock didn't know. It becomes the first one that it does.
const UNKNOWN: u64 = 0;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Saved {
    ipads: Vec<Ipad>,
    /// Since when this list holds every iPad that connects, or [`UNKNOWN`].
    since: u64,
    /// The last start, by a clock that can be right.
    #[serde(default)]
    started: u64,
    /// The iPads that moved over Wi-Fi with the token there is now.
    #[serde(default)]
    moves: u32,
    /// This PC has kept the list since it was set up.
    #[serde(default)]
    complete: bool,
    /// iPads without v3 are turned away.
    #[serde(default)]
    closed: bool,
    /// Whether they were before this list began isn't known: the keys, which
    /// can tell, didn't open yet. Until they do, `closed` is for one run only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unknown: bool,
    /// When they are at the latest. Which iPads connect never moves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_day: Option<u64>,
    /// The switch in Settings let them in: that day is sooner.
    #[serde(default)]
    let_in: bool,
    /// The last day came, and the window hasn't said so.
    #[serde(default)]
    unsaid: bool,
    /// The iPads that wanted to connect and were told "Not now", and when.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    not_now: Vec<(u64, u64)>,
}

/// A device without v3 that was turned away.
#[derive(Debug, Clone, Copy)]
pub struct Knock {
    id: u64,
    /// When it last tried.
    at: u64,
    /// It calls itself an iPad. It may be an iPhone otherwise.
    pub ipad: bool,
}

/// Why iPads without v3 are turned away from now on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    AllMoved,
    LastDay,
}

/// The list, and the file it's kept in.
#[derive(Debug, Default)]
pub struct Ipads {
    saved: Saved,
    path: Option<PathBuf>,
    saver: Arc<RecordSaver>,
    /// The clock was wrong when this PC started, or stood still for a year.
    jumped: bool,
    note: Option<PathBuf>,
    note_saver: Arc<RecordSaver>,
    /// Who the window says wants to connect.
    knocks: Option<Knock>,
    /// The session beside which another device asked for the code, and when.
    beside: Option<(u32, u64)>,
}

/// The file's text, or `None` if there is no such file. One that another
/// program has open gets a moment.
fn read(path: &Path) -> std::io::Result<Option<String>> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Ok(bytes) => return Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) if tries == 5 => return Err(error),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
        tries += 1;
    }
}

/// When this program was made, in seconds since the Unix epoch.
pub const BUILT: u64 = match u64::from_str_radix(env!("ETERNAL_BUILT"), 10) {
    Ok(built) => built,
    Err(_) => 0,
};

/// Seconds since the Unix epoch.
pub fn now_s() -> u64 {
    crate::transport::v3::wall_us() / 1_000_000
}

impl Ipads {
    /// The list of a new PC, in no file.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn kept_from_the_start() -> Self {
        Self {
            saved: Saved {
                complete: true,
                ..Saved::default()
            },
            ..Self::default()
        }
    }

    /// `fresh`: this PC runs the app for the first time. `built_s` is when
    /// this program was made, so it's later than that.
    pub fn open(path: PathBuf, fresh: bool, built_s: u64, now_s: u64) -> Self {
        #[cfg(feature = "test-hooks")]
        if crate::transport::v3::temporary_pairings() {
            return Self::kept_from_the_start();
        }
        let text = read(&path);
        let found = text.as_ref().map(|text| {
            let text = text.as_ref()?;
            serde_json::from_str::<Saved>(text).ok()
        });
        let there = !matches!(text, Ok(None));
        let mut ipads = Self {
            path: Some(path),
            ..Self::default()
        };
        let mut is_new = false;
        if let Ok(Some(saved)) = found {
            ipads.saved = saved;
            ipads.saved.closed &= !ipads.saved.unknown;
        } else {
            is_new = true;
            ipads.saved.complete = fresh && !there;
            ipads.saved.unknown = true;
            if there {
                ipads.set_aside();
            }
        }
        ipads.start(built_s, now_s);
        if is_new {
            ipads.saved.since = ipads.time(now_s);
        }
        ipads.save();
        ipads
    }

    fn start(&mut self, built_s: u64, now_s: u64) {
        let last = self.saved.started;
        let early = now_s < built_s;
        self.jumped = early || last != UNKNOWN && now_s > last.saturating_add(YEAR);
        if self.jumped {
            warn!("The clock isn't what it was: iPads without v3 are let in as before");
        }
        if !early {
            self.saved.started = now_s;
        }
    }

    /// `now_s`, if the clock can be believed.
    fn time(&self, now_s: u64) -> u64 {
        if self.jumped {
            UNKNOWN
        } else {
            now_s
        }
    }

    /// Keeps a list that can't be read under another name. If that fails, it
    /// stays where it is and this run keeps its own in memory.
    fn set_aside(&mut self) {
        let Some(path) = &self.path else { return };
        let aside = path.with_extension("json.unreadable");
        match std::fs::rename(path, &aside) {
            Ok(()) => warn!(kept_as = %aside.display(), "The list of iPads can't be read"),
            Err(error) => {
                warn!(%error, "The list of iPads can't be read or moved: starting without it");
                self.path = None;
            }
        }
    }

    /// Whether iPads without v3 connect is also written down in `dir`, where
    /// the keys are.
    pub fn beside_the_keys(&mut self, dir: &Path) {
        let path = dir.join(NOTE);
        // One that can't be read is no reason to let anybody in.
        if !matches!(
            read(&path).as_ref().map(|note| note.as_deref()),
            Ok(None | Some(LET_IN))
        ) {
            self.saved.closed = true;
        }
        self.note = Some(path);
    }

    /// The keys were looked at. `paired`: they hold an iPad's; `None` if they
    /// can't be read. Without a list, a PC that has one goes on as if it had
    /// stopped taking iPads without v3. One that can't tell takes none until
    /// the next start.
    pub fn keys_opened(&mut self, paired: Option<bool>) {
        if self.saved.unknown {
            // The note beside the keys may have told.
            self.saved.unknown = paired.is_none() && !self.saved.closed;
            self.saved.closed |= paired != Some(false);
        }
        self.save();
        // A list that is only out of reach for now settles nothing for good.
        if self.path.is_some() && !self.saved.unknown {
            self.write_note();
        }
    }

    /// The person starts over with new keys. `never_paired`: the old ones held
    /// no iPad's for certain, so what is closed for this run only opens again.
    pub fn starts_over(&mut self, never_paired: bool) {
        self.saved.closed &= !(self.saved.unknown && never_paired);
    }

    fn write_note(&self) {
        if let Some(note) = &self.note {
            let says = if self.saved.closed {
                TURNED_AWAY
            } else {
                LET_IN
            };
            self.note_saver.queue(note.clone(), says.into());
        }
    }

    /// A time ahead of the clock counts as now, and so does an unknown one.
    fn no_later_than(&mut self, now_s: u64) {
        let seen = self.saved.ipads.iter_mut().map(|ipad| &mut ipad.seen);
        for at in seen.chain([&mut self.saved.since]) {
            if *at == UNKNOWN || *at > now_s {
                *at = now_s;
            }
        }
        let latest = now_s + self.time_to_move();
        if let Some(last) = &mut self.saved.last_day {
            *last = (*last).min(latest);
        }
    }

    /// How long iPads without v3 are taken, from the day that is decided.
    fn time_to_move(&self) -> u64 {
        if self.saved.let_in {
            LET_IN_AGAIN
        } else {
            MOVING
        }
    }

    fn save(&self) {
        // An older version doesn't know `unknown`: it has to read "closed".
        let saved = Saved {
            closed: self.saved.closed || self.saved.unknown,
            ..self.saved.clone()
        };
        if let (Some(path), Ok(text)) = (&self.path, serde_json::to_string(&saved)) {
            self.saver.queue(path.clone(), text);
        }
    }

    /// What writes the files, for quitting to wait for.
    pub fn savers(&self) -> [Arc<RecordSaver>; 2] {
        [self.saver.clone(), self.note_saver.clone()]
    }

    /// Whether the person wants to hear nothing of the device `id` today.
    fn is_quiet(&self, id: u64, now_s: u64) -> bool {
        let told = self.saved.not_now.iter();
        let today = told.filter(|(_, at)| now_s.abs_diff(*at) < DAY);
        let ids: Vec<u64> = today.map(|(id, _)| *id).collect();
        ids.len() >= NOT_NOWS || ids.contains(&id)
    }

    /// The device `id` wanted to connect without v3 and was turned away. That
    /// only makes the window say so, about one device at a time.
    pub fn turned_away(&mut self, id: u64, name: &str, now_s: u64) {
        if self.is_quiet(id, now_s) {
            return;
        }
        let ipad = name.contains("iPad");
        let first = self.wants_in(now_s).unwrap_or(Knock { id, at: 0, ipad });
        self.knocks = Some(Knock { at: now_s, ..first });
    }

    /// Another device asked for the code during the `session` of a connected
    /// one. That only makes the window say so. It doesn't say who it is.
    pub fn asks_beside(&mut self, session: u32, now_s: u64) {
        if !self.is_quiet(NOBODY, now_s) {
            self.beside = Some((session, now_s));
        }
    }

    /// Whether the window has to say so.
    pub fn is_asked_beside(&self, session: u32, now_s: u64) -> bool {
        self.beside
            .is_some_and(|(during, at)| during == session && now_s.abs_diff(at) < BESIDE_FOR)
    }

    /// The person doesn't want to hear of it today.
    pub fn not_beside(&mut self, now_s: u64) {
        self.beside = None;
        self.told_not_now(NOBODY, now_s);
    }

    /// The device without v3 that the window has to say wants to connect.
    pub fn wants_in(&self, now_s: u64) -> Option<Knock> {
        self.knocks
            .filter(|knock| now_s.abs_diff(knock.at) < SAID_FOR)
    }

    /// The person doesn't want to hear of that iPad today.
    pub fn not_now(&mut self, now_s: u64) {
        if let Some(Knock { id, .. }) = self.knocks.take() {
            self.told_not_now(id, now_s);
        }
    }

    fn told_not_now(&mut self, id: u64, now_s: u64) {
        let told = &mut self.saved.not_now;
        told.retain(|(_, at)| now_s.abs_diff(*at) < DAY);
        told.push((id, now_s));
        self.save();
    }

    /// The iPad `id` connected.
    fn is_in(&mut self, id: u64) {
        self.knocks.take_if(|knock| knock.id == id);
    }

    /// The iPad `id` connected without v3. One that sends no id can't move,
    /// so nothing waits for it. Nor for one that moved, unless its user typed
    /// a code or scanned one (`paired`).
    pub fn seen(&mut self, id: u64, paired: bool, now_s: u64) {
        self.is_in(id);
        if id == 0 || !paired && self.has_moved(id) {
            return;
        }
        // A day's difference is enough, and saves the file once a day.
        let is_fresh = |ipad: &Ipad| {
            ipad.id == id && ipad.moved.is_none() && now_s.saturating_sub(ipad.seen) < DAY
        };
        if self.saved.ipads.iter().any(is_fresh) {
            return;
        }
        let seen = self.time(now_s);
        self.keep(Ipad {
            id,
            seen,
            moved: None,
        });
    }

    /// The iPad `id` connected with v3, in `slot` of the pairings.
    pub fn moved(&mut self, id: u64, slot: &[u8; 16], now_s: u64) {
        self.is_in(id);
        let slot = Some(crate::pairing::token_hex(slot));
        let ipads = &self.saved.ipads;
        if id == 0 || ipads.iter().any(|i| i.id == id && i.moved == slot) {
            return;
        }
        let seen = self.time(now_s);
        self.keep(Ipad {
            id,
            seen,
            moved: slot,
        });
    }

    /// Whether another iPad may move with the token ([`FREE_MOVES`]).
    pub fn more_may_move(&self) -> bool {
        self.more_may_move_beside(0)
    }

    /// The same while `moving` others are just being stored.
    pub fn more_may_move_beside(&self, moving: usize) -> bool {
        self.saved.moves as usize + moving < FREE_MOVES as usize
    }

    /// One moved with it over Wi-Fi.
    pub fn moved_with_token(&mut self) {
        self.saved.moves = self.saved.moves.saturating_add(1);
        self.save();
    }

    /// The token is another one.
    pub fn new_token(&mut self) {
        self.saved.moves = 0;
        self.save();
    }

    /// Puts `ipad` on the list, in place of what it says about it.
    fn keep(&mut self, ipad: Ipad) {
        let ipads = &mut self.saved.ipads;
        ipads.retain(|other| other.id != ipad.id);
        ipads.push(ipad);
        if ipads.len() > MAX_IPADS {
            ipads.remove(0);
        }
        self.save();
    }

    pub fn has_moved(&self, id: u64) -> bool {
        let mut ipads = self.saved.ipads.iter();
        ipads.any(|ipad| ipad.id == id && ipad.moved.is_some())
    }

    /// The iPads this PC took in the last 90 days that haven't moved.
    pub fn not_moved(&self, now_s: u64) -> usize {
        self.saved
            .ipads
            .iter()
            .filter(|ipad| ipad.moved.is_none() && now_s.saturating_sub(ipad.seen) < REMEMBERED)
            .count()
    }

    /// All of them were forgotten in Settings.
    pub fn forget(&mut self) {
        self.saved.ipads.clear();
        self.save();
    }

    /// Whether every iPad this PC took in the last 90 days has moved. A PC
    /// that hasn't kept the list for as long can't tell.
    pub fn all_moved(&self, now_s: u64) -> bool {
        let saved = &self.saved;
        (saved.complete || now_s.saturating_sub(saved.since) >= REMEMBERED)
            && self.not_moved(now_s) == 0
    }

    pub fn takes_older(&self) -> bool {
        !self.saved.closed
    }

    /// The switch in Settings.
    pub fn take_older(&mut self, takes: bool, now_s: u64) {
        self.saved.closed = !takes;
        self.saved.unknown = false;
        if takes {
            self.saved.since = self.time(now_s);
            self.saved.complete = false;
            self.saved.let_in = true;
            self.saved.last_day = (!self.jumped).then_some(now_s + LET_IN_AGAIN);
            self.knocks = None;
        }
        self.saved.unsaid = false;
        self.save();
        self.write_note();
    }

    /// The days left until the last one, once that is known.
    pub fn days_left(&self, now_s: u64) -> Option<u64> {
        let last = self.saved.last_day.filter(|_| !self.jumped)?;
        Some(last.saturating_sub(now_s).div_ceil(DAY))
    }

    /// Whether the window has to say that the last day came.
    pub fn last_day_came(&self) -> bool {
        self.saved.unsaid
    }

    /// The person has seen it.
    pub fn last_day_seen(&mut self) {
        self.saved.unsaid = false;
        self.save();
    }

    /// Turns iPads without v3 away from now on, if all have moved or the last
    /// day is over. `paired`: an iPad has a v3 pairing. The first one sets
    /// that day.
    pub fn close_in_time(&mut self, paired: bool, now_s: u64) -> Option<Closed> {
        if self.jumped {
            return None;
        }
        self.no_later_than(now_s);
        if self.saved.closed {
            return None;
        }
        if (paired || self.saved.let_in) && self.saved.last_day.is_none() {
            self.saved.last_day = Some(now_s + self.time_to_move());
            self.save();
        }
        let why = if paired && self.all_moved(now_s) {
            info!(
                "Every iPad this PC knows has the new connection: older ones are turned away now"
            );
            Closed::AllMoved
        } else if self.saved.last_day.is_some_and(|last| now_s >= last) {
            info!("The last day for iPads without the new connection is over: they are turned away now");
            self.saved.unsaid = true;
            Closed::LastDay
        } else {
            return None;
        };
        self.saved.closed = true;
        self.save();
        self.write_note();
        Some(why)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOT: [u8; 16] = [7; 16];

    fn list(complete: bool) -> Ipads {
        Ipads {
            saved: Saved {
                since: DAY,
                complete,
                ..Saved::default()
            },
            ..Ipads::default()
        }
    }

    /// Whether this closes it because all have moved.
    fn closes(ipads: &mut Ipads, paired: bool, now_s: u64) -> bool {
        let why = ipads.close_in_time(paired, now_s);
        assert_ne!(why, Some(Closed::LastDay));
        why.is_some()
    }

    #[test]
    fn a_new_pc_stops_taking_older_ipads_once_its_own_have_moved() {
        let mut ipads = list(true);
        assert!(!closes(&mut ipads, false, DAY), "it has none yet");
        ipads.seen(1, false, DAY);
        ipads.seen(2, false, DAY);
        ipads.moved(1, &SLOT, DAY);
        assert!(!closes(&mut ipads, true, 2 * DAY));
        ipads.moved(2, &[8; 16], DAY);
        assert!(closes(&mut ipads, true, 2 * DAY));
        assert!(!ipads.takes_older());
        assert!(!closes(&mut ipads, true, 2 * DAY), "only once");
    }

    #[test]
    fn an_ipad_not_seen_for_90_days_holds_nothing_up() {
        let mut ipads = list(true);
        ipads.seen(1, false, DAY);
        assert!(!closes(&mut ipads, true, 90 * DAY));
        assert!(closes(&mut ipads, true, 91 * DAY));
    }

    #[test]
    fn an_ipad_without_an_id_holds_nothing_up() {
        let mut ipads = list(true);
        ipads.seen(0, true, DAY);
        assert_eq!(ipads.not_moved(DAY), 0);
        assert!(closes(&mut ipads, true, DAY));
    }

    #[test]
    fn an_ipad_that_moved_waits_only_if_its_user_pairs_it_again() {
        let mut ipads = list(true);
        ipads.seen(1, false, DAY);
        ipads.moved(1, &SLOT, DAY);
        ipads.seen(1, false, 3 * DAY);
        assert!(ipads.has_moved(1) && ipads.all_moved(3 * DAY));
        ipads.seen(1, true, 3 * DAY);
        assert!(!ipads.has_moved(1) && !ipads.all_moved(3 * DAY));
    }

    #[test]
    fn a_clock_that_goes_back_never_adds_to_the_wait() {
        let mut ipads = list(false);
        ipads.saved.since = 1_000 * DAY;
        ipads.seen(1, false, 1_000 * DAY);
        // The clock was wrong, and is right again.
        assert!(!closes(&mut ipads, true, 100 * DAY));
        assert!(!closes(&mut ipads, true, 189 * DAY));
        assert!(closes(&mut ipads, true, 190 * DAY));
    }

    #[test]
    fn a_pc_from_before_the_list_waits_90_days() {
        let mut ipads = list(false);
        ipads.seen(1, false, DAY);
        ipads.moved(1, &SLOT, DAY);
        assert!(!closes(&mut ipads, true, 90 * DAY));
        assert!(closes(&mut ipads, true, 91 * DAY));
    }

    #[test]
    fn the_last_day_comes_whoever_connects_until_then() {
        let mut ipads = list(true);
        assert_eq!(
            ipads.close_in_time(false, 500 * DAY),
            None,
            "no pairing yet"
        );
        assert_eq!(ipads.days_left(500 * DAY), None);
        // The first pairing sets the day. One more device each week, that never
        // moves, changes nothing about it.
        for week in 0..25 {
            let now = (500 + 7 * week) * DAY;
            ipads.seen(100 + week, true, now);
            assert_eq!(ipads.close_in_time(true, now), None, "week {week}");
            assert_eq!(ipads.days_left(now), Some(180 - 7 * week));
        }
        ipads.seen(1, true, 679 * DAY);
        assert_eq!(ipads.close_in_time(true, 680 * DAY - 1), None);
        assert!(!ipads.last_day_came());
        let closed = ipads.close_in_time(true, 680 * DAY);
        assert_eq!(closed, Some(Closed::LastDay));
        assert!(!ipads.takes_older());
        assert_eq!(ipads.close_in_time(true, 681 * DAY), None, "only once");

        // The window says so once.
        assert!(ipads.last_day_came());
        ipads.last_day_seen();
        assert!(!ipads.last_day_came());

        // The switch lets them in for 30 days more.
        ipads.take_older(true, 700 * DAY);
        ipads.seen(1, true, 728 * DAY);
        assert_eq!(ipads.close_in_time(true, 730 * DAY - 1), None);
        let closed = ipads.close_in_time(true, 730 * DAY);
        assert_eq!(closed, Some(Closed::LastDay));
    }

    #[test]
    fn a_clock_that_goes_back_never_puts_the_last_day_off() {
        let mut ipads = list(true);
        ipads.seen(1, true, 1_000 * DAY);
        assert_eq!(ipads.close_in_time(true, 1_000 * DAY), None);
        ipads.seen(1, true, 100 * DAY);
        assert_eq!(ipads.close_in_time(true, 100 * DAY), None);
        assert_eq!(ipads.days_left(100 * DAY), Some(180));
    }

    /// A start with the clock at `now_s`, of a program made on day 1,000.
    fn started(ipads: Ipads, now_s: u64) -> Ipads {
        let mut again = Ipads {
            saved: ipads.saved,
            ..Ipads::default()
        };
        again.start(1_000 * DAY, now_s);
        again
    }

    #[test]
    fn a_clock_that_jumped_decides_nothing() {
        // It stands before the program was made, or years ahead.
        for wrong in [DAY, 999 * DAY, 1_466 * DAY, 9_000 * DAY] {
            let mut ipads = started(list(true), 1_100 * DAY);
            ipads.saved.since = 1_100 * DAY;
            ipads.seen(1, false, 1_100 * DAY);
            assert_eq!(ipads.close_in_time(false, 1_100 * DAY), None);

            let mut ipads = started(ipads, wrong);
            ipads.seen(2, false, wrong);
            ipads.moved(3, &SLOT, wrong);
            assert_eq!(ipads.close_in_time(true, wrong), None, "{wrong}");
            assert_eq!(ipads.close_in_time(true, wrong + 400 * DAY), None);
            assert_eq!(ipads.days_left(wrong), None);
            assert!(ipads.takes_older() && !ipads.last_day_came());

            // The clock is right again: all of it counts from there.
            let mut ipads = started(ipads, 1_110 * DAY);
            assert_eq!(ipads.close_in_time(true, 1_110 * DAY), None);
            assert_eq!(ipads.days_left(1_110 * DAY), Some(180));
            assert_eq!(ipads.not_moved(1_191 * DAY), 1, "the one seen since");
            assert!(closes(&mut ipads, true, 1_200 * DAY));
        }
    }

    #[test]
    fn a_pc_that_was_off_for_long_goes_on_at_its_second_start() {
        let mut ipads = started(list(true), 1_100 * DAY);
        ipads.seen(1, true, 1_100 * DAY);
        assert_eq!(ipads.close_in_time(true, 1_100 * DAY), None);
        let mut ipads = started(ipads, 1_900 * DAY);
        assert_eq!(ipads.close_in_time(true, 1_900 * DAY), None);
        let mut ipads = started(ipads, 1_901 * DAY);
        assert!(ipads.close_in_time(true, 1_901 * DAY).is_some());
    }

    #[test]
    fn the_switch_lets_them_in_for_30_days_whatever_the_clock_does() {
        let mut ipads = started(list(true), 1_300 * DAY);
        ipads.take_older(true, 1_300 * DAY);
        ipads.seen(1, true, 1_300 * DAY);
        assert_eq!(ipads.close_in_time(true, 1_100 * DAY), None);
        assert_eq!(ipads.days_left(1_100 * DAY), Some(30));

        // Turned on while the clock was wrong.
        let mut ipads = started(list(true), DAY);
        ipads.take_older(true, DAY);
        ipads.seen(1, true, DAY);
        let mut ipads = started(ipads, 1_300 * DAY);
        assert_eq!(ipads.close_in_time(false, 1_300 * DAY), None);
        assert_eq!(ipads.days_left(1_300 * DAY), Some(30));
    }

    #[test]
    fn a_note_beside_the_keys_is_enough_to_stay_closed() {
        let dir = std::env::temp_dir().join(format!("em-older-apps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (note, takes) in [
            (None, true),
            (Some(LET_IN), true),
            (Some(TURNED_AWAY), false),
            (Some(""), false),
        ] {
            if let Some(note) = note {
                std::fs::write(dir.join(NOTE), note).unwrap();
            }
            let mut ipads = list(true);
            ipads.beside_the_keys(&dir);
            assert_eq!(ipads.takes_older(), takes, "{note:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn without_its_list_a_pc_with_private_pairings_stays_closed() {
        let dir = std::env::temp_dir().join(format!("em-no-list-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for paired in [false, true] {
            let path = dir.join(format!("{paired}.json"));
            let mut ipads = Ipads::open(path, false, 0, DAY);
            ipads.keys_opened(Some(paired));
            assert_eq!(ipads.takes_older(), !paired);
            for saver in ipads.savers() {
                assert!(saver.flush(std::time::Duration::from_secs(20)));
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keys_that_dont_open_settle_nothing_for_good() {
        let dir = std::env::temp_dir().join(format!("em-unknown-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, note) = (dir.join(RECORD), dir.join(NOTE));
        let start = |paired, then: &dyn Fn(&mut Ipads)| {
            let mut ipads = Ipads::open(path.clone(), true, 0, DAY);
            ipads.beside_the_keys(&dir);
            ipads.keys_opened(paired);
            then(&mut ipads);
            for saver in ipads.savers() {
                assert!(saver.flush(std::time::Duration::from_secs(20)));
            }
            ipads.takes_older()
        };
        let clean = || {
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(&note);
        };
        let nothing = |_: &mut Ipads| {};

        for paired in [false, true] {
            clean();
            assert!(!start(None, &nothing) && !start(None, &nothing));
            assert!(!note.exists());
            // An older version of this app reads that they are turned away.
            assert!(std::fs::read_to_string(&path)
                .unwrap()
                .contains(r#""closed":true"#));
            assert_eq!(start(Some(paired), &nothing), !paired);
            assert_eq!(start(Some(false), &nothing), !paired, "settled");
            // Once it is, keys that don't open change nothing.
            assert_eq!(start(None, &nothing), !paired);
        }
        // The switch settles it.
        for takes in [false, true] {
            clean();
            start(None, &|ipads| ipads.take_older(takes, DAY));
            assert_eq!(start(Some(!takes), &nothing), takes);
        }
        // So does the note, with or without the keys.
        for paired in [None, Some(false)] {
            clean();
            std::fs::write(&note, TURNED_AWAY).unwrap();
            assert!(!start(paired, &nothing) && !start(Some(false), &nothing));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// This one can end before it has looked at the keys.
    #[test]
    fn an_older_version_never_reads_open_while_it_isnt_known() {
        let dir = std::env::temp_dir().join(format!("em-not-known-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(RECORD);
        let says = |ipads: &Ipads, closed: bool| {
            assert!(ipads.savers()[0].flush(std::time::Duration::from_secs(20)));
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains(&format!(r#""closed":{closed}"#)), "{text}");
        };
        for _ in 0..2 {
            let mut ipads = Ipads::open(path.clone(), true, 0, DAY);
            says(&ipads, true);
            ipads.seen(1, true, DAY);
            says(&ipads, true);
            ipads.keys_opened(None);
            says(&ipads, true);
        }
        let mut ipads = Ipads::open(path.clone(), true, 0, DAY);
        ipads.keys_opened(Some(false));
        assert!(ipads.takes_older());
        says(&ipads, false);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_ipad_that_was_turned_away_is_said_until_not_now() {
        let mut ipads = list(true);
        let now = 9 * DAY;
        assert!(ipads.wants_in(now).is_none());
        ipads.turned_away(1, "iPad", now);
        assert!(ipads.wants_in(now + SAID_FOR - 1).is_some());
        assert!(
            ipads.wants_in(now + SAID_FOR).is_none(),
            "nobody asks any more"
        );

        // "Not now" is for the day, however often it tries.
        ipads.turned_away(1, "iPad", now);
        ipads.not_now(now);
        ipads.turned_away(1, "iPad", now + DAY - 1);
        assert!(ipads.wants_in(now + DAY - 1).is_none());
        // Another iPad may still be the person's own.
        ipads.turned_away(2, "iPad", now + DAY - 1);
        assert!(ipads
            .wants_in(now + DAY - 1)
            .is_some_and(|knock| knock.ipad));
        ipads.turned_away(1, "iPad", now + DAY);
        assert!(ipads.wants_in(now + DAY).is_some());
    }

    #[test]
    fn only_a_device_that_says_so_is_called_an_ipad() {
        for (name, ipad) in [("My iPad", true), ("iPhone", false), ("Desk", false)] {
            let mut ipads = list(true);
            ipads.turned_away(1, name, DAY);
            assert_eq!(ipads.wants_in(DAY).unwrap().ipad, ipad, "{name}");
        }
    }

    #[test]
    fn made_up_ids_dont_bring_it_back_all_day() {
        let mut ipads = list(true);
        let now = 9 * DAY;
        let mut said = 0;
        for id in 0..500 {
            ipads.turned_away(id, "iPad", now + id);
            if ipads.wants_in(now + id).is_some() {
                said += 1;
                ipads.not_now(now + id);
            }
        }
        assert_eq!(said, NOT_NOWS);
        assert!(ipads.saved.not_now.len() <= NOT_NOWS);
        assert!(ipads.takes_older() && ipads.saved.ipads.is_empty());
    }

    #[test]
    fn one_that_asks_beside_another_is_as_quiet() {
        let mut ipads = list(true);
        ipads.asks_beside(7, DAY);
        assert!(ipads.is_asked_beside(7, DAY + BESIDE_FOR - 1));
        assert!(!ipads.is_asked_beside(7, DAY + BESIDE_FOR));
        // Each try counts anew.
        ipads.asks_beside(7, DAY + 200);
        assert!(ipads.is_asked_beside(7, DAY + BESIDE_FOR + 199));
        assert!(!ipads.is_asked_beside(8, DAY), "that session is over");
        ipads.not_beside(DAY);
        ipads.asks_beside(8, 2 * DAY - 1);
        assert!(!ipads.is_asked_beside(8, 2 * DAY - 1));
        // Said twice, it is for every card.
        ipads.turned_away(1, "iPad", DAY);
        ipads.not_now(DAY);
        ipads.turned_away(2, "iPad", DAY);
        assert!(ipads.wants_in(DAY).is_none());
        ipads.asks_beside(8, 2 * DAY);
        assert!(ipads.is_asked_beside(8, 2 * DAY));
    }

    #[test]
    fn nothing_is_said_any_more_once_it_is_in() {
        let connects: [fn(&mut Ipads); 3] = [
            |ipads| ipads.seen(1, true, DAY),
            |ipads| ipads.moved(1, &SLOT, DAY),
            |ipads| ipads.take_older(true, DAY),
        ];
        for connects in connects {
            let mut ipads = list(true);
            ipads.turned_away(1, "iPad", DAY);
            connects(&mut ipads);
            assert!(ipads.wants_in(DAY).is_none());
        }
        // Another one that connects changes nothing about it.
        let mut ipads = list(true);
        ipads.turned_away(1, "iPad", DAY);
        ipads.moved(2, &SLOT, DAY);
        assert!(ipads.wants_in(DAY).is_some());
    }

    #[test]
    fn the_list_outlives_a_restart() {
        let dir = std::env::temp_dir().join(format!("em-ipads-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(RECORD);
        let mut ipads = Ipads::open(path.clone(), true, 0, DAY);
        ipads.seen(1, false, DAY);
        ipads.seen(2, false, DAY);
        ipads.moved(1, &SLOT, DAY);
        for _ in 0..FREE_MOVES {
            assert!(ipads.more_may_move());
            ipads.moved_with_token();
        }
        assert_eq!(ipads.close_in_time(true, DAY), None);
        ipads.take_older(false, DAY);
        ipads.turned_away(3, "iPad", DAY);
        ipads.not_now(DAY);
        for saver in ipads.savers() {
            assert!(saver.flush(std::time::Duration::from_secs(20)));
        }
        let mut again = Ipads::open(path, false, 0, 2 * DAY);
        for saver in again.savers() {
            assert!(saver.flush(std::time::Duration::from_secs(20)));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!again.takes_older());
        assert_eq!(again.not_moved(2 * DAY), 1);
        assert_eq!(again.saved.since, DAY);
        assert_eq!(again.days_left(2 * DAY), Some(179));
        assert!(!again.more_may_move());
        again.turned_away(3, "iPad", 2 * DAY - 1);
        assert!(again.wants_in(2 * DAY - 1).is_none(), "it was told not now");
    }
}
