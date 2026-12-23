//! What this computer is called on iPads. The user can change it, and it
//! starts with a suggestion. It is only for showing: iPads find the computer,
//! pair and reconnect by its network name (`discovery::hostname`), which stays
//! as it is.

use std::time::Duration;

use eternal_wire::v2::control::{Computer, COMPUTER_MAC, COMPUTER_WINDOWS, MAX_COMPUTER_NAME_LEN};
use parking_lot::{Condvar, Mutex};

use crate::i18n::{self, Lang};

/// The longest name, in characters. A character has four bytes at most, so it
/// fits in the message too.
pub const MAX_CHARS: usize = MAX_COMPUTER_NAME_LEN / 4;

pub struct ComputerName {
    names: Mutex<Names>,
    changed: Condvar,
    /// Names of other computers near by, for tests, which browse no network.
    test_nearby: Mutex<Option<Vec<String>>>,
    /// Finds the other computers (`discovery::NearbyNames`).
    #[cfg(not(target_os = "macos"))]
    pub(crate) mdns: Mutex<Option<mdns_sd::ServiceDaemon>>,
}

struct Names {
    chosen: Option<String>,
    suggested: String,
    /// Counts the changes of what is shown.
    changes: u64,
}

impl Names {
    fn shown(&self) -> &str {
        self.chosen.as_deref().unwrap_or(&self.suggested)
    }
}

impl Default for ComputerName {
    fn default() -> Self {
        Self {
            names: Mutex::new(Names {
                chosen: None,
                suggested: network_name(),
                changes: 0,
            }),
            changed: Condvar::new(),
            test_nearby: Mutex::new(None),
            #[cfg(not(target_os = "macos"))]
            mdns: Mutex::new(None),
        }
    }
}

impl ComputerName {
    /// The name iPads show.
    pub fn shown(&self) -> String {
        self.names.lock().shown().to_string()
    }

    /// The name the user gave it, to save.
    pub fn chosen(&self) -> Option<String> {
        self.names.lock().chosen.clone()
    }

    /// The user's name for it, as typed or saved. An empty one, or the
    /// suggestion itself, goes back to the suggestion.
    pub fn choose(&self, typed: &str) {
        let name = clean(typed);
        self.change(|names| {
            names.chosen = (!name.is_empty() && name != names.suggested).then_some(name);
        });
    }

    /// Suggests a name in `lang`. Windows can take a moment to say whose
    /// account this is, the first time.
    pub fn suggest(&self, lang: Lang) {
        let suggested = suggestion(lang, owner());
        self.change(|names| names.suggested = suggested);
    }

    fn change(&self, change: impl FnOnce(&mut Names)) {
        let mut names = self.names.lock();
        let before = names.shown().to_string();
        change(&mut names);
        if names.shown() != before {
            names.changes += 1;
            crate::telemetry::note_computer_name(names.shown());
            self.changed.notify_all();
        }
    }

    /// Waits until the shown name is another one than at `seen` changes, for
    /// `timeout` at most. Whether it is.
    pub(crate) fn wait_for_change(&self, seen: &mut u64, timeout: Duration) -> bool {
        let mut names = self.names.lock();
        if names.changes == *seen {
            self.changed.wait_for(&mut names, timeout);
        }
        std::mem::replace(seen, names.changes) != names.changes
    }

    /// What a connected iPad hears about this computer.
    pub fn told(&self) -> Computer {
        Computer {
            kind: match platform() {
                "windows" => COMPUTER_WINDOWS,
                "macos" => COMPUTER_MAC,
                _ => 0,
            },
            name: self.shown(),
        }
    }

    #[doc(hidden)]
    pub fn set_test_nearby(&self, names: &[&str]) {
        *self.test_nearby.lock() = Some(names.iter().map(|name| name.to_string()).collect());
    }

    pub(crate) fn test_nearby(&self) -> Option<Vec<String>> {
        self.test_nearby.lock().clone()
    }
}

/// What kind of computer this is, as announced on the network. iPads know
/// "windows" and "macos".
pub(crate) fn platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "other"
    }
}

/// `typed` as one line without anything that would change the text around
/// it. One that is too long ends in "…".
pub fn clean(typed: &str) -> String {
    let words = typed
        .split(|c: char| c.is_whitespace() || c.is_control())
        .map(|word| {
            word.chars()
                .filter(|c| !i18n::bidi::is_bidi_control(*c))
                .collect::<String>()
        })
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if words.chars().count() <= MAX_CHARS {
        return words;
    }
    let start: String = words.chars().take(MAX_CHARS - 1).collect();
    format!("{}…", start.trim_end())
}

fn network_name() -> String {
    crate::discovery::full_hostname()
        .map(|name| clean(&name))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "EternalMonitor".to_string())
}

/// "Sam's PC" after the owner of a Windows account, else the computer's own
/// name.
fn suggestion(lang: Lang, owner: Option<&str>) -> String {
    match owner {
        Some(owner) => clean(&i18n::text_in(lang, "{name}'s PC", &[("name", owner)])),
        None => network_name(),
    }
}

/// The first name of whoever is signed in to Windows, read once.
fn owner() -> Option<&'static str> {
    static OWNER: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    OWNER
        .get_or_init(|| account_names().iter().find_map(|name| first_name(name)))
        .as_deref()
}

/// Account names that are nobody's.
const NOBODY: [&str; 12] = [
    "user",
    "users",
    "admin",
    "administrator",
    "owner",
    "guest",
    "default",
    "defaultuser0",
    "home",
    "pc",
    "windows",
    "microsoft",
];

/// The first name in an account's name: "Sam Miller", "Miller, Sam" or "sam".
fn first_name(account: &str) -> Option<String> {
    let account = clean(account);
    let given = match account.split_once(',') {
        Some((_, given)) if !given.trim().is_empty() => given,
        _ => &account,
    };
    let first = given.split_whitespace().next()?;
    let nobody = NOBODY.contains(&first.to_lowercase().as_str());
    if nobody || first.contains(['@', '\\']) || !first.chars().any(char::is_alphabetic) {
        return None;
    }
    let mut letters = first.chars();
    let initial = letters.next()?;
    Some(initial.to_uppercase().chain(letters).collect())
}

/// What Windows calls the signed-in account, best first: its full name, then
/// the user name.
#[cfg(windows)]
fn account_names() -> Vec<String> {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::NetworkManagement::NetManagement::{
        NetApiBufferFree, NetUserGetInfo, USER_INFO_10,
    };
    use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameDisplay};

    let mut names = Vec::new();
    let mut buffer = [0u16; 256];
    let mut length = buffer.len() as u32;
    // SAFETY: the buffer holds `length` characters, and Windows writes no more.
    if unsafe { GetUserNameExW(NameDisplay, PWSTR(buffer.as_mut_ptr()), &mut length) }.as_bool() {
        let name = &buffer[..(length as usize).min(buffer.len())];
        names.push(String::from_utf16_lossy(name));
    }
    let Ok(user) = std::env::var("USERNAME") else {
        return names;
    };
    let mut info: *mut u8 = std::ptr::null_mut();
    // SAFETY: on success `info` is a USER_INFO_10 that Windows allocated, read
    // before it is freed.
    unsafe {
        if NetUserGetInfo(None, &HSTRING::from(&user), 10, &mut info) == 0 && !info.is_null() {
            if let Ok(name) = (*info.cast::<USER_INFO_10>()).usri10_full_name.to_string() {
                names.push(name);
            }
            NetApiBufferFree(Some(info.cast_const().cast()));
        }
    }
    names.push(user);
    names
}

/// A Mac's own name is a good one already.
#[cfg(not(windows))]
fn account_names() -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_plain_line_of_forty_characters() {
        assert_eq!(clean("  Main \t PC\r\n"), "Main PC");
        assert_eq!(clean("a\u{0}b\u{1b}[31m"), "a b [31m");
        assert_eq!(clean("\u{202e}CP niaM\u{2066}"), "CP niaM");
        assert_eq!(clean(" \u{200f} \n"), "");
        assert_eq!(clean("<b>{pc}</b> %s"), "<b>{pc}</b> %s");
        assert_eq!(clean("حاسوب سامي"), "حاسوب سامي");
        // One picture made of several characters stays whole.
        assert_eq!(
            clean("\u{1F468}\u{200D}\u{1F4BB} PC"),
            "\u{1F468}\u{200D}\u{1F4BB} PC"
        );
        assert_eq!(MAX_CHARS, 40);
        assert_eq!(clean(&"x".repeat(40)), "x".repeat(40));
        let cut = format!("{}…", "x".repeat(39));
        assert_eq!(clean(&"x".repeat(41)), cut);
        assert_eq!(clean(&cut), cut);
        let words = format!("{} yyy", "x".repeat(38));
        assert_eq!(clean(&words), format!("{}…", "x".repeat(38)));
    }

    #[test]
    fn a_windows_pc_is_suggested_its_owners_first_name() {
        let suggested = |account: &str| suggestion(Lang::En, first_name(account).as_deref());
        assert_eq!(suggested("Sam Miller"), "Sam's PC");
        assert_eq!(suggested("Miller, Sam J."), "Sam's PC");
        assert_eq!(suggested("sam"), "Sam's PC");
        assert_eq!(suggested("سامي حداد"), "سامي's PC");
        for nobody in ["", " ", "User", "admin", "sam@example.com", "1234"] {
            assert_eq!(suggested(nobody), network_name(), "{nobody:?}");
        }
        assert_eq!(suggestion(Lang::De, Some("Sam")), "PC von Sam");
        for lang in Lang::ALL {
            assert!(suggestion(lang, Some("Sam")).contains("Sam"));
        }
    }

    #[test]
    fn the_last_name_chosen_is_shown_and_an_empty_one_goes_back() {
        let name = ComputerName::default();
        let suggested = name.shown();
        name.choose("Main PC");
        name.choose(" Brother's  PC ");
        assert_eq!(name.shown(), "Brother's PC");
        assert_eq!(name.chosen().as_deref(), Some("Brother's PC"));
        assert_eq!(name.told().name, "Brother's PC");
        for back in ["", " \n", suggested.as_str()] {
            name.choose("Main PC");
            name.choose(back);
            assert_eq!((name.shown(), name.chosen()), (suggested.clone(), None));
        }
    }

    #[test]
    fn whoever_waits_hears_of_a_change_and_of_nothing_else() {
        let name = ComputerName::default();
        let mut seen = 0;
        name.choose("Main PC");
        assert!(name.wait_for_change(&mut seen, Duration::from_secs(60)));
        name.choose("Main PC");
        assert!(!name.wait_for_change(&mut seen, Duration::ZERO));
        std::thread::scope(|scope| {
            scope.spawn(|| name.choose("Other PC"));
            assert!(name.wait_for_change(&mut seen, Duration::from_secs(60)));
        });
        assert_eq!(name.shown(), "Other PC");
    }
}
