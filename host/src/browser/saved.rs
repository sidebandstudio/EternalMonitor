//! Remembered browsers live beside the settings. Updating the list replaces
//! the complete file, using the credential store's synced disk operations.
use std::path::PathBuf;
use std::sync::Arc;

use eternal_credstore::{Disk, Keyring, StdDisk};
use eternal_wire::v3::Zeroizing;
use parking_lot::Mutex;
use ring::aead;
use serde::{Deserialize, Serialize};

use crate::pairing::{new_token, token_hex};

const FILE: &str = "browser-pairings";
const TEMP: &str = "browser-pairings.new";
const MAX: usize = 32;
const MONTH: u64 = 30 * 86400;

#[derive(Clone, Serialize, Deserialize)]
pub struct SavedBrowser {
    pub id: [u8; 16],
    pub name: String,
    pub added: u64,
    pub last_used: u64,
    pub control: bool,
}

impl SavedBrowser {
    pub fn expires(&self) -> u64 {
        self.last_used.saturating_add(MONTH)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Record {
    pub info: SavedBrowser,
    pub key: String,
    // Keep the row available for a retry until its removal is on disk.
    #[serde(skip)]
    removing: bool,
}

impl Record {
    pub fn new(id: [u8; 16], name: String, now: u64) -> Option<Self> {
        let key = token_hex(&new_token().ok()?) + &token_hex(&new_token().ok()?);
        Some(Self {
            info: SavedBrowser {
                id,
                name,
                added: now,
                last_used: now,
                control: false,
            },
            key,
            removing: false,
        })
    }
}

#[derive(Clone, Default)]
pub(super) struct Book {
    records: Vec<Record>,
    storage: Option<Arc<Mutex<Storage>>>,
    failed: bool,
    #[cfg(test)]
    pub before_write: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct Storage {
    disk: StdDisk,
    keys: Box<dyn Keyring + Send>,
}

fn keyring() -> Option<Box<dyn Keyring + Send>> {
    #[cfg(test)]
    assert!(!crate::transport::v3::temporary_pairings());
    #[cfg(windows)]
    let keys = eternal_credstore::keyring::DpapiRegistry::new(
        crate::transport::v3::KEYRING_SUBKEY,
        "browser-pairings",
    );
    #[cfg(target_os = "macos")]
    let keys = eternal_credstore::keyring::MacKeychain::new(
        if crate::build_identity::DEVELOPER {
            "com.sidebandstudio.eternalmonitor.machost.dev.browser"
        } else {
            "com.sidebandstudio.eternalmonitor.machost.browser"
        },
        "browser-pairings",
    );
    #[cfg(any(windows, target_os = "macos"))]
    {
        Some(Box::new(keys))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    None
}

// Only the first save creates an item in the protected store.
fn wrapping_key(keys: &mut dyn Keyring, create: bool) -> Option<aead::LessSafeKey> {
    let bytes = match keys.load().ok()? {
        Some(bytes) => bytes,
        None if create => {
            let mut bytes = Zeroizing::new(vec![0; aead::AES_256_GCM.key_len()]);
            getrandom::fill(&mut bytes).ok()?;
            keys.store(&bytes).ok()?;
            bytes
        }
        None => return None,
    };
    let key = aead::UnboundKey::new(&aead::AES_256_GCM, &bytes).ok()?;
    Some(aead::LessSafeKey::new(key))
}

impl Book {
    #[cfg(test)]
    pub fn fail_writes(&mut self) {
        self.failed = true;
    }

    pub fn clear(&mut self) {
        self.records.clear();
    }
    pub fn load(dir: Option<PathBuf>, token: &[u8; 16]) -> Self {
        #[cfg(feature = "test-hooks")]
        if crate::transport::v3::temporary_pairings() {
            // A book without backing storage remembers browsers for this run.
            return Self::default();
        }
        Self::open(dir, token, keyring())
    }

    fn open(dir: Option<PathBuf>, token: &[u8; 16], keys: Option<Box<dyn Keyring + Send>>) -> Self {
        let Some((disk, mut keys)) = dir.and_then(|d| StdDisk::new(d).ok()).zip(keys) else {
            return Self {
                failed: true,
                ..Self::default()
            };
        };
        let mut read = || {
            let Some(mut bytes) = disk.read(FILE).ok()? else {
                return Some(Vec::new());
            };
            let nonce = aead::Nonce::try_assume_unique_for_key(bytes.get(..12)?).ok()?;
            let plain = wrapping_key(&mut *keys, false)?
                .open_in_place(nonce, aead::Aad::from(token), &mut bytes[12..])
                .ok()?;
            let records: Vec<Record> = serde_json::from_slice(plain).ok()?;
            (records.len() <= MAX).then_some(records)
        };
        // A reset token starts with an empty list.
        Self {
            records: read().unwrap_or_default(),
            storage: Some(Arc::new(Mutex::new(Storage { disk, keys }))),
            ..Self::default()
        }
    }

    pub fn valid(&self, at: u64) -> impl Iterator<Item = &Record> {
        self.listed(at).filter(|r| !r.removing)
    }

    pub fn listed(&self, at: u64) -> impl Iterator<Item = &Record> {
        // One from later than tomorrow was saved while the clock was wrong.
        self.records
            .iter()
            .filter(move |r| r.info.expires() > at && r.info.last_used <= at.saturating_add(86400))
    }

    pub fn find(&self, id: &[u8; 16], at: u64) -> Option<&Record> {
        self.valid(at).find(|r| r.info.id == *id)
    }

    pub fn put(&mut self, record: Record, token: &[u8; 16]) -> Option<()> {
        let mut next: Vec<_> = self
            .valid(record.info.last_used)
            .filter(|r| r.info.id != record.info.id)
            .cloned()
            .collect();
        if next.len() >= MAX {
            let (oldest, _) = next
                .iter()
                .enumerate()
                .min_by_key(|(_, browser)| browser.info.last_used)?;
            next.remove(oldest);
        }
        next.push(record);
        self.write(next, token)
    }

    pub fn mark_removed(&mut self, id: Option<[u8; 16]>) {
        for row in &mut self.records {
            if id.is_none_or(|id| id == row.info.id) {
                row.removing = true;
            }
        }
    }

    pub fn write_removals(&mut self, token: &[u8; 16]) -> Option<()> {
        let next = self
            .records
            .iter()
            .filter(|r| !r.removing)
            .cloned()
            .collect();
        self.write(next, token)
    }

    fn write(&mut self, next: Vec<Record>, token: &[u8; 16]) -> Option<()> {
        #[cfg(test)]
        if let Some(before) = &self.before_write {
            before();
        }
        if self.failed {
            return None;
        }
        if let Some(storage) = &self.storage {
            let mut storage = storage.lock();
            let mut nonce = [0u8; 12];
            getrandom::fill(&mut nonce).ok()?;
            let mut body = Zeroizing::new(serde_json::to_vec(&next).ok()?);
            wrapping_key(&mut *storage.keys, true)?
                .seal_in_place_append_tag(
                    aead::Nonce::assume_unique_for_key(nonce),
                    aead::Aad::from(token),
                    &mut *body,
                )
                .ok()?;
            let mut file = nonce.to_vec();
            file.extend_from_slice(&body);
            storage.disk.write_synced(TEMP, &file).ok()?;
            storage.disk.rename(TEMP, FILE).ok()?;
            storage.disk.sync_dir().ok()?;
        }
        self.records = next;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_save_creates_a_key_and_the_next_reuses_it() {
        let mut keys = eternal_credstore::keyring::MemKeyring::flushing();
        assert!(wrapping_key(&mut keys, false).is_none());
        assert!(keys.load().unwrap().is_none());
        wrapping_key(&mut keys, true).unwrap();
        let first = keys.load().unwrap().unwrap();
        assert_eq!(first.len(), 32);
        wrapping_key(&mut keys, true).unwrap();
        assert_eq!(keys.load().unwrap().unwrap(), first);
        let mut other = eternal_credstore::keyring::MemKeyring::flushing();
        wrapping_key(&mut other, true).unwrap();
        assert_ne!(other.load().unwrap().unwrap(), first);
    }

    #[test]
    fn a_full_list_keeps_the_browsers_used_most_recently() {
        let token = [3; 16];
        let mut book = Book::default();
        for i in 0..MAX as u8 {
            let record = Record::new([i; 16], "Browser".into(), u64::from(i)).unwrap();
            book.put(record, &token).unwrap();
        }
        let mut first = book.find(&[0; 16], 100).unwrap().clone();
        first.info.last_used = 100;
        book.put(first, &token).unwrap();
        assert_eq!(book.valid(100).count(), MAX);
        let new = Record::new([99; 16], "Browser".into(), 101).unwrap();
        book.put(new, &token).unwrap();
        assert_eq!(book.valid(101).count(), MAX);
        assert!(book.find(&[0; 16], 101).is_some());
        assert!(book.find(&[1; 16], 101).is_none());
        assert!(book.find(&[99; 16], 101).is_some());
    }

    #[test]
    fn a_browser_keeps_its_own_key_until_removed_or_idle_for_a_month() {
        let dir = std::env::temp_dir().join(token_hex(&new_token().unwrap()));
        let open_with = |token, key| {
            let mut keys = eternal_credstore::keyring::MemKeyring::flushing();
            keys.store(&[key; 32]).unwrap();
            Book::open(Some(dir.clone()), &token, Some(Box::new(keys)))
        };
        let open = |token| open_with(token, 7);
        let token = [1; 16];
        let mut book = open(token);
        let first = Record::new([3; 16], "Firefox".into(), 100).unwrap();
        let mut other = Record::new([4; 16], "Chrome".into(), 100).unwrap();
        assert_ne!(first.key, other.key);
        book.put(first.clone(), &token).unwrap();
        book.put(other.clone(), &token).unwrap();
        let bytes = std::fs::read(dir.join(FILE)).unwrap();
        assert!(!bytes
            .windows(first.key.len())
            .any(|w| w == first.key.as_bytes()));
        assert_eq!(open([2; 16]).valid(100).count(), 0);
        assert_eq!(open_with(token, 8).valid(100).count(), 0);
        let mut book = open(token);
        assert_eq!(book.valid(100 + MONTH - 1).count(), 2);
        other.info.last_used += 1;
        book.put(other.clone(), &token).unwrap();
        assert_eq!(open(token).valid(100 + MONTH).count(), 1);
        assert_eq!(open(token).valid(101 + MONTH).count(), 0);
        book.mark_removed(Some(first.info.id));
        book.write_removals(&token).unwrap();
        let mut book = open(token);
        assert!(book.find(&first.info.id, 110).is_none());
        assert_eq!(book.find(&other.info.id, 110).unwrap().key, other.key);
        book.mark_removed(None);
        book.write_removals(&token).unwrap();
        assert_eq!(open(token).valid(110).count(), 0);
        std::fs::remove_file(dir.join(FILE)).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn a_clock_correction_allows_one_day_of_leeway() {
        let mut book = Book::default();
        let record = Record::new([3; 16], "Browser".into(), 86401).unwrap();
        book.put(record, &[1; 16]).unwrap();
        assert_eq!(book.valid(1).count(), 1);
        assert_eq!(book.valid(0).count(), 0);
    }
}
