//! Remembered browsers live beside the settings. Updating the list replaces
//! the complete file, using the credential store's synced disk operations.
use std::path::PathBuf;

use eternal_credstore::{Disk, StdDisk};
use eternal_wire::v3::Zeroizing;
use ring::{aead, hkdf};
use serde::{Deserialize, Serialize};

use crate::pairing::{new_token, token_hex};

const FILE: &str = "browser-pairings";
const TEMP: &str = "browser-pairings.new";
const LABEL: &[u8] = b"EternalMonitor saved browsers v1";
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

#[derive(Default)]
pub(super) struct Book {
    records: Vec<Record>,
    disk: Option<StdDisk>,
    failed: bool,
}

fn wrapping_key(token: &[u8; 16]) -> aead::LessSafeKey {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, LABEL).extract(token);
    let key = prk
        .expand(&[b"storage"], &aead::AES_256_GCM)
        .expect("AES key length");
    aead::LessSafeKey::new(key.into())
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
        let Some(disk) = dir.and_then(|d| StdDisk::new(d).ok()) else {
            return Self {
                failed: true,
                ..Self::default()
            };
        };
        let read = || {
            let Some(mut bytes) = disk.read(FILE).ok()? else {
                return Some(Vec::new());
            };
            let nonce = aead::Nonce::try_assume_unique_for_key(bytes.get(..12)?).ok()?;
            let plain = wrapping_key(token)
                .open_in_place(nonce, aead::Aad::from(LABEL), &mut bytes[12..])
                .ok()?;
            let records: Vec<Record> = serde_json::from_slice(plain).ok()?;
            (records.len() <= MAX).then_some(records)
        };
        // A reset token starts with an empty list.
        Self {
            records: read().unwrap_or_default(),
            disk: Some(disk),
            failed: false,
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

    pub fn remove(&mut self, id: Option<[u8; 16]>, token: &[u8; 16]) -> Option<()> {
        for row in &mut self.records {
            if id.is_none_or(|id| id == row.info.id) {
                row.removing = true;
            }
        }
        let next = self
            .records
            .iter()
            .filter(|r| !r.removing)
            .cloned()
            .collect();
        self.write(next, token)
    }

    fn write(&mut self, next: Vec<Record>, token: &[u8; 16]) -> Option<()> {
        if self.failed {
            return None;
        }
        if let Some(disk) = &mut self.disk {
            let mut nonce = [0u8; 12];
            getrandom::fill(&mut nonce).ok()?;
            let mut body = Zeroizing::new(serde_json::to_vec(&next).ok()?);
            wrapping_key(token)
                .seal_in_place_append_tag(
                    aead::Nonce::assume_unique_for_key(nonce),
                    aead::Aad::from(LABEL),
                    &mut *body,
                )
                .ok()?;
            let mut file = nonce.to_vec();
            file.extend_from_slice(&body);
            disk.write_synced(TEMP, &file).ok()?;
            disk.rename(TEMP, FILE).ok()?;
            disk.sync_dir().ok()?;
        }
        self.records = next;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let open = |token| Book::load(Some(dir.clone()), &token);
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
        let mut book = open(token);
        assert_eq!(book.valid(100 + MONTH - 1).count(), 2);
        other.info.last_used += 1;
        book.put(other.clone(), &token).unwrap();
        assert_eq!(open(token).valid(100 + MONTH).count(), 1);
        assert_eq!(open(token).valid(101 + MONTH).count(), 0);
        book.remove(Some(first.info.id), &token).unwrap();
        let mut book = open(token);
        assert!(book.find(&first.info.id, 110).is_none());
        assert_eq!(book.find(&other.info.id, 110).unwrap().key, other.key);
        book.remove(None, &token).unwrap();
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
