//! What is new in each release, for the window: `i18n/whats-new/<version>.json`
//! at the repository root, one file per release, shared with the iPad app and
//! compiled in. `scripts/check_whats_new.py` checks the files.
//!
//! After an update the window shows it once. A big release has a page, with at
//! most five things that are new or better, each with a scene. Fixes are one
//! closed line, there and everywhere else. A small release is one line on the
//! home page. A PC that never had another version sees none of it.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::gui::Platform;
use crate::i18n::Lang;

/// Every release with a file, the newest first.
const FILES: &[(&str, &str)] = &[
    ("0.4.1", include_str!("../../i18n/whats-new/0.4.1.json")),
    ("0.4.0", include_str!("../../i18n/whats-new/0.4.0.json")),
];

/// In the order in which a list groups them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    New,
    Better,
    Fixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum App {
    Windows,
    Linux,
    Mac,
    Ipad,
    Iphone,
}

/// The moving picture beside a thing. One only a device shows is `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scene {
    Desk,
    Fix,
    Iphone,
    Buttons,
    Cable,
    #[serde(other)]
    Other,
}

/// Where "Try it" leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Try {
    Home,
    Connect,
    Fix,
    Buttons,
    #[serde(other)]
    Other,
}

/// A text by language code.
pub type Words = BTreeMap<String, String>;

#[derive(Debug, Deserialize)]
pub struct Thing {
    pub kind: Kind,
    #[serde(rename = "for")]
    apps: Vec<App>,
    pub title: Words,
    /// One sentence. With it and a scene, the thing has a place on the page;
    /// otherwise it is only in All changes.
    #[serde(default)]
    pub text: Words,
    pub scene: Option<Scene>,
    #[serde(rename = "try")]
    pub leads_to: Option<Try>,
}

impl Thing {
    fn is_for(&self, platform: Platform) -> bool {
        self.apps.contains(match platform {
            Platform::Windows => &App::Windows,
            Platform::Linux => &App::Linux,
            Platform::Mac => &App::Mac,
        })
    }

    fn has_a_card(&self) -> bool {
        self.kind != Kind::Fixed && self.scene.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Size {
    Big,
    Small,
    /// Nothing anyone would notice.
    Nothing,
}

#[derive(Debug, Deserialize)]
struct File {
    size: Size,
    #[serde(default)]
    things: Vec<Thing>,
}

pub struct Release {
    pub version: Version,
    size: Size,
    things: Vec<Thing>,
}

impl Release {
    pub fn things(&self, platform: Platform) -> impl Iterator<Item = &Thing> {
        self.things
            .iter()
            .filter(move |thing| thing.is_for(platform))
    }
}

static RELEASES: LazyLock<Vec<Release>> = LazyLock::new(|| {
    let read = |(version, text): &(&str, &str)| {
        let file: File = serde_json::from_str(text).expect("the compiled-in texts are valid");
        Release {
            version: Version::parse(version).expect("a file is named after its release"),
            size: file.size,
            things: file.things,
        }
    };
    FILES.iter().map(read).collect()
});

/// What a page or a line after an update shows.
#[derive(Default)]
pub struct Since {
    /// At most five things with a card. Without any, it is a small update.
    pub cards: Vec<&'static Thing>,
    /// New and better things of small releases.
    pub others: Vec<&'static Thing>,
    pub fixes: Vec<&'static Thing>,
}

/// A Beta says what its release says.
fn release_of(version: &str) -> Option<Version> {
    let version = Version::parse(version).ok()?;
    Some(Version::new(version.major, version.minor, version.patch))
}

pub fn same_release(one: &str, other: &str) -> bool {
    release_of(one) == release_of(other)
}

/// All changes up to `current`, the newest release first.
pub fn all(current: &str, platform: Platform) -> Vec<&'static Release> {
    let current = release_of(current);
    let there = |release: &&Release| {
        Some(&release.version) <= current.as_ref() && release.things(platform).next().is_some()
    };
    RELEASES.iter().filter(there).collect()
}

/// What came after `before`, up to `current`. `before` is unknown on a PC
/// whose version never kept it: then it is the current release.
pub fn since(before: Option<&str>, current: &str, platform: Platform) -> Since {
    let mut releases = all(current, platform);
    match before.and_then(release_of) {
        Some(before) => releases.retain(|release| release.version > before),
        None => releases.truncate(1),
    }
    of(&releases, platform)
}

/// The page of the newest big release up to `current`, for Help and Settings.
pub fn latest_page(current: &str, platform: Platform) -> Since {
    let mut releases = all(current, platform);
    if let Some(big) = releases.iter().position(|r| r.size == Size::Big) {
        releases.truncate(big + 1);
    }
    of(&releases, platform)
}

fn of(releases: &[&'static Release], platform: Platform) -> Since {
    let mut since = Since::default();
    for release in releases {
        for thing in release.things(platform) {
            match thing.kind {
                Kind::Fixed => since.fixes.push(thing),
                _ if release.size == Size::Big && thing.has_a_card() => since.cards.push(thing),
                _ if release.size == Size::Big => {}
                _ => since.others.push(thing),
            }
        }
    }
    since.cards.truncate(5);
    since.cards.sort_by_key(|thing| thing.kind);
    since
}

/// `words` in `lang`, and in English.
pub fn read(words: &Words, lang: Lang) -> (&str, &str) {
    let english = words.get(Lang::En.code()).map_or("", String::as_str);
    let here = words.get(lang.code()).map_or(english, String::as_str);
    (here, english)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_beta_and_its_release_say_the_same_once() {
        let cards = |before, current| since(before, current, Platform::Windows).cards.len();
        assert_eq!(cards(Some("0.3.8"), "0.4.0"), 5);
        assert_eq!(cards(Some("0.3.8"), "0.4.0-beta.7"), 5);
        assert_eq!(cards(None, "0.4.0-beta.7"), 5);
        assert_eq!(cards(Some("0.4.0-beta.6"), "0.4.0-beta.7"), 0);
        assert_eq!(cards(Some("0.4.0"), "0.4.0"), 0);
        // An older version that was put over it.
        assert_eq!(cards(Some("0.4.0"), "0.3.8"), 0);
        assert!(all("0.3.8", Platform::Windows).is_empty());
        assert!(same_release("0.4.0-beta.6", "0.4.0"));
        assert!(!same_release("0.3.9", "0.4.0-beta.6"));
    }

    #[test]
    fn fixes_have_no_card_and_a_mac_hears_only_of_itself() {
        for platform in [Platform::Windows, Platform::Mac, Platform::Linux] {
            let page = latest_page("0.4.0", platform);
            assert!((1..=5).contains(&page.cards.len()));
            assert!(page.cards.iter().all(|thing| thing.kind != Kind::Fixed));
            assert!(page.fixes.iter().all(|thing| thing.kind == Kind::Fixed));
            for thing in page.cards {
                assert_ne!(thing.scene, Some(Scene::Other), "{:?}", thing.title);
                assert_ne!(thing.leads_to, Some(Try::Other), "{:?}", thing.title);
            }
        }
        let linux = latest_page("0.4.0", Platform::Linux);
        assert!(linux
            .cards
            .iter()
            .any(|thing| thing.scene == Some(Scene::Cable)));
        for thing in all("0.4.0", Platform::Linux)
            .into_iter()
            .flat_map(|release| release.things(Platform::Linux))
        {
            for line in thing.title.values().chain(thing.text.values()) {
                assert!(
                    !line.contains("Apple Devices") && !line.contains("Windows"),
                    "{line}"
                );
            }
        }
        let mac = latest_page("0.4.0", Platform::Mac);
        assert!(mac
            .cards
            .iter()
            .all(|thing| thing.scene != Some(Scene::Fix)));
    }
}
