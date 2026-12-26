//! The iPads that have used our app over a cable here. Only they go our own
//! way without anybody asking for it.
//!
//! Kept on this PC only, and not by their serial numbers: a file holds what
//! those become with a secret that is in there too. Neither is ever logged or
//! part of a report, so there is no `Debug`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::pairing::{new_token, parse_token, token_hex};

/// More than anybody has; the oldest goes first.
const MOST: usize = 32;

#[derive(Default)]
pub struct Known {
    /// None in tests: nothing is kept.
    path: Option<PathBuf>,
    saved: Saved,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    secret: String,
    ipads: Vec<String>,
}

impl Known {
    /// What the file at `path` holds. One that can't be read is an empty one:
    /// then an iPad is taken again once its user opens our window.
    pub fn load(path: Option<PathBuf>) -> Self {
        let text = path.as_ref().and_then(|path| std::fs::read(path).ok());
        let saved = text.and_then(|text| serde_json::from_slice(&text).ok());
        Self {
            path,
            saved: saved.unwrap_or_default(),
        }
    }

    fn mark(&self, key: &str) -> Option<String> {
        let secret = parse_token(&self.saved.secret)?;
        let secret = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &secret);
        let mark = ring::hmac::sign(&secret, key.as_bytes());
        Some(token_hex(mark.as_ref()[..16].try_into().ok()?))
    }

    pub fn has(&self, key: &str) -> bool {
        (self.mark(key)).is_some_and(|mark| self.saved.ipads.contains(&mark))
    }

    pub fn add(&mut self, key: &str) {
        if self.has(key) {
            return;
        }
        if parse_token(&self.saved.secret).is_none() {
            let Ok(secret) = new_token() else {
                return;
            };
            self.saved = Saved {
                secret: token_hex(&secret),
                ipads: Vec::new(),
            };
        }
        self.saved.ipads.extend(self.mark(key));
        let old = self.saved.ipads.len().saturating_sub(MOST);
        self.saved.ipads.drain(..old);
        self.save();
    }

    /// Of all of them, the file too.
    pub fn forget(&mut self) {
        self.saved = Saved::default();
        if let Some(path) = self.path.as_ref().filter(|path| path.exists()) {
            if let Err(error) = std::fs::remove_file(path) {
                warn!(%error, "Can't forget the iPads of the cable");
                self.save();
            }
        }
    }

    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let new = path.with_extension("new");
        let text = serde_json::to_vec(&self.saved).unwrap_or_default();
        let saved = std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, path));
        if let Err(error) = saved {
            warn!(%error, "Can't remember the iPad on the cable");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ipads_an_earlier_version_knew_are_known() {
        let old = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/old/0.4.0-beta.235/changed/cable.json"
        );
        let known = Known::load(Some(old.into()));
        assert!(known.has("SAMPLE0001") && known.has("SAMPLE0002"));
        assert!(!known.has("SAMPLE0003"));
    }

    #[test]
    fn an_ipad_is_known_until_all_are_forgotten_and_never_by_its_number() {
        let dir = std::env::temp_dir().join(format!("eternal-known-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cable.json");
        let load = || Known::load(Some(path.clone()));
        let mut known = load();
        assert!(!known.has("0000aaaa1111"));
        known.add("0000aaaa1111");
        known.add("0000aaaa1111");
        assert!(known.has("0000aaaa1111") && !known.has("0000bbbb2222"));
        assert!(load().has("0000aaaa1111"), "also at the next start");
        assert_eq!(load().saved.ipads.len(), 1);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.to_lowercase().contains("aaaa1111"));

        known.forget();
        assert!(!known.has("0000aaaa1111") && !load().has("0000aaaa1111"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

        // Another secret, so the file doesn't tell that it is the same one.
        known.add("0000aaaa1111");
        assert_ne!(std::fs::read_to_string(&path).unwrap(), text);
        std::fs::write(&path, "{").unwrap();
        assert!(!load().has("0000aaaa1111"));
        for n in 0..40 {
            known.add(&format!("number {n}"));
        }
        assert_eq!(load().saved.ipads.len(), MOST);
        assert!(known.has("number 39") && !known.has("number 0"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
