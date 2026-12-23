//! The iPads that connect without the v3 transport, and until when this PC
//! takes them.
//!
//! A PC that seals its connections goes on taking iPads whose app is older,
//! until every one it has seen in the last 90 days has moved to v3. Then it
//! stops by itself. A PC that was in use before it kept this list can't know
//! about every iPad yet: it waits 90 days from the first start with the list.
//! The switch in Settings stops it sooner, or lets those iPads in again for
//! as long.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tracing::info;

use crate::vdd_settings::RecordSaver;

/// In the app data folder.
pub const RECORD: &str = "ipads.json";
const DAY: u64 = 24 * 60 * 60;
const REMEMBERED: u64 = 90 * DAY;
const MAX_IPADS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Ipad {
    /// The id it sends when it connects; 0 for all that send none.
    id: u64,
    /// When it last connected without v3, in seconds since the Unix epoch.
    seen: u64,
    /// Its place among the v3 pairings, in hex, since it moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    moved: Option<String>,
    /// Taken off the list in Settings: it pairs again before it's let in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    removed: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    ipads: Vec<Ipad>,
    /// Since when this list holds every iPad that connects.
    since: u64,
    /// This PC has kept the list since it was set up.
    #[serde(default)]
    complete: bool,
    /// iPads without v3 are turned away.
    #[serde(default)]
    closed: bool,
}

/// The list, and the file it's kept in.
#[derive(Debug, Default)]
pub struct Ipads {
    saved: Saved,
    path: Option<PathBuf>,
    saver: Arc<RecordSaver>,
}

/// Seconds since the Unix epoch.
pub fn now_s() -> u64 {
    crate::transport::v3::wall_us() / 1_000_000
}

impl Ipads {
    /// `fresh`: this PC runs the app for the first time.
    pub fn open(path: PathBuf, fresh: bool, now_s: u64) -> Self {
        let read = |path: &Path| -> Option<Saved> {
            serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
        };
        let found = read(&path);
        let new = found.is_none();
        let ipads = Self {
            saved: found.unwrap_or(Saved {
                since: now_s,
                complete: fresh,
                ..Saved::default()
            }),
            path: Some(path),
            ..Self::default()
        };
        if new {
            ipads.save();
        }
        ipads
    }

    fn save(&self) {
        if let (Some(path), Ok(text)) = (&self.path, serde_json::to_string(&self.saved)) {
            self.saver.queue(path.clone(), text);
        }
    }

    /// What writes the file, for quitting to wait for.
    pub fn saver(&self) -> Arc<RecordSaver> {
        self.saver.clone()
    }

    /// The iPad `id` connected without v3.
    pub fn seen(&mut self, id: u64, now_s: u64) {
        let ipads = &mut self.saved.ipads;
        let i = ipads.iter().position(|ipad| ipad.id == id);
        // A day's difference is enough, and saves the file once a day.
        if i.is_some_and(|i| {
            let ipad = &ipads[i];
            ipad.moved.is_none() && !ipad.removed && now_s.saturating_sub(ipad.seen) < DAY
        }) {
            return;
        }
        i.map(|i| ipads.remove(i));
        ipads.push(Ipad {
            id,
            seen: now_s,
            moved: None,
            removed: false,
        });
        if ipads.len() > MAX_IPADS {
            ipads.remove(0);
        }
        self.save();
    }

    /// The iPad `id` connected with v3, in `slot` of the pairings.
    pub fn moved(&mut self, id: u64, slot: &[u8; 16]) {
        let slot = crate::pairing::token_hex(slot);
        let Some(ipad) = self.saved.ipads.iter_mut().find(|ipad| ipad.id == id) else {
            return;
        };
        if id != 0 && (ipad.removed || ipad.moved.as_ref() != Some(&slot)) {
            ipad.moved = Some(slot);
            ipad.removed = false;
            self.save();
        }
    }

    /// The iPad in `slot` of the pairings was removed in Settings.
    pub fn remove(&mut self, slot: &[u8; 16]) {
        let slot = crate::pairing::token_hex(slot);
        for ipad in &mut self.saved.ipads {
            if ipad.moved.as_ref() == Some(&slot) {
                ipad.removed = true;
            }
        }
        self.save();
    }

    /// Whether the iPad `id` was removed and hasn't paired again.
    pub fn is_removed(&self, id: u64) -> bool {
        self.saved
            .ipads
            .iter()
            .any(|ipad| ipad.id == id && ipad.removed)
    }

    /// All of them were forgotten in Settings.
    pub fn forget(&mut self) {
        self.saved.ipads.clear();
        self.save();
    }

    /// Whether every iPad this PC took in the last 90 days has moved. A PC
    /// that hasn't kept the list for as long can't tell.
    pub fn all_moved(&self, now_s: u64) -> bool {
        let recent = |at: u64| now_s.saturating_sub(at) < REMEMBERED;
        let saved = &self.saved;
        (saved.complete || !recent(saved.since))
            && saved
                .ipads
                .iter()
                .all(|ipad| ipad.moved.is_some() || !recent(ipad.seen))
    }

    pub fn takes_older(&self) -> bool {
        !self.saved.closed
    }

    /// The switch in Settings.
    pub fn take_older(&mut self, takes: bool, now_s: u64) {
        self.saved.closed = !takes;
        if takes {
            self.saved.since = now_s;
            self.saved.complete = false;
        }
        self.save();
    }

    /// Turns iPads without v3 away from now on, if all have moved. `paired`:
    /// an iPad has a v3 pairing.
    pub fn close_if_all_moved(&mut self, paired: bool, now_s: u64) -> bool {
        if self.saved.closed || !paired || !self.all_moved(now_s) {
            return false;
        }
        info!("Every iPad this PC knows has the new connection: older ones are turned away now");
        self.saved.closed = true;
        self.save();
        true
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

    #[test]
    fn a_new_pc_stops_taking_older_ipads_once_its_own_have_moved() {
        let mut ipads = list(true);
        assert!(!ipads.close_if_all_moved(false, DAY), "it has none yet");
        ipads.seen(1, DAY);
        ipads.seen(2, DAY);
        ipads.moved(1, &SLOT);
        assert!(!ipads.close_if_all_moved(true, 2 * DAY));
        ipads.moved(2, &[8; 16]);
        assert!(ipads.close_if_all_moved(true, 2 * DAY));
        assert!(!ipads.takes_older());
        assert!(!ipads.close_if_all_moved(true, 2 * DAY), "only once");
    }

    #[test]
    fn an_ipad_not_seen_for_90_days_holds_nothing_up() {
        let mut ipads = list(true);
        ipads.seen(1, DAY);
        assert!(!ipads.close_if_all_moved(true, 90 * DAY));
        assert!(ipads.close_if_all_moved(true, 91 * DAY));
    }

    #[test]
    fn a_pc_from_before_the_list_waits_90_days() {
        let mut ipads = list(false);
        ipads.seen(1, DAY);
        ipads.moved(1, &SLOT);
        assert!(!ipads.close_if_all_moved(true, 90 * DAY));
        assert!(ipads.close_if_all_moved(true, 91 * DAY));
        // And as long again once the switch lets them in.
        ipads.take_older(true, 100 * DAY);
        assert!(ipads.takes_older());
        assert!(!ipads.close_if_all_moved(true, 189 * DAY));
        assert!(ipads.close_if_all_moved(true, 190 * DAY));
    }

    #[test]
    fn a_removed_ipad_pairs_again_first() {
        let mut ipads = list(true);
        ipads.seen(1, DAY);
        ipads.moved(1, &SLOT);
        ipads.remove(&[8; 16]);
        assert!(!ipads.is_removed(1));
        ipads.remove(&SLOT);
        assert!(ipads.is_removed(1) && !ipads.is_removed(2));
        ipads.seen(1, DAY);
        assert!(!ipads.is_removed(1), "it was let in with a code");
        ipads.moved(1, &SLOT);
        ipads.remove(&SLOT);
        ipads.moved(1, &SLOT);
        assert!(!ipads.is_removed(1), "it scanned the code");
    }

    #[test]
    fn the_list_outlives_a_restart() {
        let dir = std::env::temp_dir().join(format!("em-ipads-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(RECORD);
        let mut ipads = Ipads::open(path.clone(), true, DAY);
        ipads.seen(1, DAY);
        ipads.moved(1, &SLOT);
        ipads.remove(&SLOT);
        ipads.take_older(false, DAY);
        assert!(ipads.saver().flush(std::time::Duration::from_secs(20)));
        let again = Ipads::open(path, false, 2 * DAY);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(again.is_removed(1) && !again.takes_older());
        assert_eq!(again.saved.since, DAY);
    }
}
