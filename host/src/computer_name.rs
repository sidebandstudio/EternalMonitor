//! What this computer is called on iPads. The user can change it, and it
//! starts with a suggestion. It is only for showing: iPads find the computer,
//! pair and reconnect by its network name (`discovery::hostname`), which stays
//! as it is.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use eternal_wire::name;
use eternal_wire::v2::control::{Computer, COMPUTER_LINUX, COMPUTER_MAC, COMPUTER_WINDOWS};
use parking_lot::{Condvar, Mutex};

use crate::i18n::{self, Lang};

pub struct ComputerName {
    names: Mutex<Names>,
    changed: Condvar,
    /// It takes sealed connections. Announced with the name.
    seals: AtomicBool,
    /// Names of other computers near by, for tests, which browse no network.
    test_nearby: Mutex<Option<Vec<String>>>,
    /// Finds the other computers (`discovery::NearbyNames`).
    #[cfg(not(target_os = "macos"))]
    pub(crate) mdns: Mutex<Option<mdns_sd::ServiceDaemon>>,
}

struct Names {
    chosen: Option<String>,
    suggested: String,
    /// The language to suggest a name in.
    lang: Lang,
    /// Counts the changes of what is shown.
    changes: u64,
    #[cfg(target_os = "linux")]
    bound: std::net::Ipv4Addr,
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
                lang: Lang::En,
                changes: 0,
                #[cfg(target_os = "linux")]
                bound: std::net::Ipv4Addr::LOCALHOST,
            }),
            changed: Condvar::new(),
            seals: AtomicBool::new(false),
            test_nearby: Mutex::new(None),
            #[cfg(not(target_os = "macos"))]
            mdns: Mutex::new(None),
        }
    }
}

impl ComputerName {
    /// Publish only interfaces the UDP socket actually accepts. A change
    /// wakes the same mDNS worker that announces a name change.
    #[cfg(target_os = "linux")]
    pub(crate) fn listening(&self, ip: std::net::Ipv4Addr) {
        let mut names = self.names.lock();
        if names.bound != ip {
            names.bound = ip;
            names.changes += 1;
            self.changed.notify_all();
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn bound(&self) -> std::net::Ipv4Addr {
        self.names.lock().bound
    }

    /// The name iPads show.
    pub fn shown(&self) -> String {
        self.names.lock().shown().to_string()
    }

    /// v3 is on, before anything is announced.
    pub fn seals(&self) {
        self.seals.store(true, Ordering::Relaxed);
    }

    /// The newest protocol it speaks now, for the announcement: which app
    /// version it runs says nothing about that.
    pub fn proto(&self) -> &'static str {
        if self.seals.load(Ordering::Relaxed) {
            "3"
        } else {
            "2"
        }
    }

    /// The name the user gave it, to save.
    pub fn chosen(&self) -> Option<String> {
        self.names.lock().chosen.clone()
    }

    /// The name saved the last time, as it is. Whether it is also what this
    /// computer would be called without it doesn't matter.
    pub fn restore(&self, saved: Option<&str>) {
        let saved = saved.map(clean).filter(|name| !name.is_empty());
        self.change(|names| names.chosen = saved);
    }

    /// The user's name for it, as typed. An empty one, or the suggestion
    /// itself, goes back to the suggestion.
    pub fn choose(&self, typed: &str) {
        let name = clean(typed);
        self.change(|names| {
            names.chosen = (!name.is_empty() && name != names.suggested).then_some(name);
        });
    }

    /// Suggests a name in `lang`. The first time, Windows can take long to say
    /// whose account this is: a company's PC asks its domain. The suggestion
    /// changes once it has.
    pub fn suggest(self: &Arc<Self>, lang: Lang) {
        static OWNER: OnceLock<Owner> = OnceLock::new();
        self.suggest_after(lang, &OWNER, Owner::read);
    }

    fn suggest_after(
        self: &Arc<Self>,
        lang: Lang,
        owner: &'static OnceLock<Owner>,
        read: impl FnOnce() -> Owner + Send + 'static,
    ) {
        self.names.lock().lang = lang;
        if let Some(owner) = owner.get() {
            return self.use_owner(owner);
        }
        let computer = self.clone();
        std::thread::spawn(move || computer.use_owner(owner.get_or_init(read)));
    }

    /// In the language chosen last, whichever call this is for.
    fn use_owner(&self, owner: &Owner) {
        self.change(|names| names.suggested = suggestion(names.lang, owner));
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
                "linux" => COMPUTER_LINUX,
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

/// What kind of computer this is, as announced on the network.
pub(crate) fn platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "other"
    }
}

/// See [`name::clean`]. The message for it has room for every name.
pub fn clean(typed: &str) -> String {
    name::clean(typed, None)
}

fn network_name() -> String {
    crate::discovery::full_hostname()
        .map(|name| clean(&name))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "EternalMonitor".to_string())
}

/// "Sam's PC" or "Sam's laptop" after the owner of a Windows account, else
/// the computer's own name.
fn suggestion(lang: Lang, owner: &Owner) -> String {
    let Some(name) = owner.first_name.as_deref() else {
        return network_name();
    };
    let text = if owner.laptop {
        "{name}'s laptop"
    } else {
        "{name}'s PC"
    };
    let text = clean(&i18n::text_in(lang, text, &[("name", name)]));
    if lang == Lang::Fr && name.starts_with(|c| "AEIOUÀÂÄÉÈÊËÎÏÔÖÙÛÜ".contains(c)) {
        return text.replacen(&format!("de {name}"), &format!("d’{name}"), 1);
    }
    text
}

/// Whose computer this is, and what to call it.
struct Owner {
    first_name: Option<String>,
    laptop: bool,
}

impl Owner {
    fn read() -> Self {
        Self {
            first_name: owners_name(&account_names(), family_name_first()),
            laptop: has_battery(),
        }
    }
}

/// The owner's first name, from the names of the account, best first. The
/// first real one decides: when that isn't a person's, a user name made of it
/// isn't either.
fn owners_name(accounts: &[String], family_first: bool) -> Option<String> {
    let mut accounts = accounts.iter().map(|account| clean(account));
    let account = accounts.find(|name| !name.is_empty() && !name.contains(['@', '\\']))?;
    first_name(&account, family_first)
}

/// Words in the names of accounts that are no person's: what Windows and PC
/// makers call them, and families, companies and places.
const NOBODY: &str = "
    defaultuser defaultaccount wdagutilityaccount default windows microsoft hp dell
    lenovo asus acer msi samsung medion user users admin administrator owner guest
    account home house family office work school pc computer laptop desktop test gaming
    gamer student localadmin team company corp corporation inc ltd llc co group service
    support reception and usuario usuária usuário administrador administradora propietario propietaria
    proprietário proprietária invitado invitada convidado convidada cuenta conta casa
    familia família oficina escritório trabajo trabalho escuela escola ordenador
    computadora computador equipo empresa sa ltda utilisateur utilisatrice
    administrateur propriétaire invité invitée compte maison famille bureau travail
    école ordinateur entreprise sarl benutzer nutzer anwender besitzer gast konto
    zuhause familie büro praxis kanzlei arbeit schule rechner firma gmbh ag kg ug verein
    und
    пользователь юзер админ администратор владелец гость дом семья офис работа школа пк
    компьютер ноутбук ооо مستخدم المستخدم مسؤول المسؤول مدير المدير مالك المالك ضيف
    الضيف عائلة منزل البيت مكتب المكتب شركة كمبيوتر حاسوب उपयोगकर्ता यूज़र यूजर एडमिन
    व्यवस्थापक प्रशासक स्वामी मालिक अतिथि मेहमान घर परिवार ऑफ़िस कार्यालय कंप्यूटर";

/// Said before a person's name.
const TITLES: &str = "
    dr prof professor mr mrs ms miss mx sir jr phd sr sra srta dra señor
    señora lic mme mlle monsieur madame herr frau dipl ing med mag г-н г-жа д-р доктор
    профессор د دكتور الدكتور الدكتورة السيد السيدة أستاذ الأستاذ श्री श्रीमती सुश्री डॉ";

/// A name that begins with one of these is another kind, or a first name of
/// more than one word.
const NOT_FIRST: &str = "
    the my our der die das mein unser el los las mi la le les mon os meu мой عبد أبو ابو
    أم मेरा";

/// The first name in an account's name: "Sam Miller", "Miller, Sam", "sam" or
/// "sam.miller". None when it may be nobody's or the family's.
fn first_name(account: &str, family_first: bool) -> Option<String> {
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| c.is_whitespace() || c.is_numeric() || ".,_()/".contains(c))
            .map(|word| word.trim_matches('-').to_string())
            .filter(|word| !word.is_empty())
            .collect()
    };
    let is_in = |word: &String, list: &str| {
        let word = word.to_lowercase();
        list.split_whitespace().any(|entry| entry == word)
    };
    let all = words(account);
    let several = account.contains(['&', '+']);
    if several || all.iter().any(|word| is_in(word, NOBODY)) || account.chars().any(is_east_asian) {
        return None;
    }
    let after_comma = account.split_once(',').map(|(_, given)| words(given));
    let after_comma = after_comma.filter(|given| !given.is_empty());
    if family_first && after_comma.is_none() {
        return None;
    }
    let named_so = after_comma.is_some();
    let mut given = after_comma.unwrap_or(all);
    let before = given.len();
    given.retain(|word| !is_in(word, TITLES));
    let first = given.first()?;
    // "Dr. Miller" has only the family name.
    let only_family = !named_so && given.len() < before && given.len() == 1;
    // One letter stands for a name.
    let initial = first.chars().filter(|c| c.is_alphabetic()).count() < 2;
    if only_family
        || initial
        || is_in(first, NOT_FIRST)
        || (!named_so && begins_with_family(&given))
    {
        return None;
    }
    let mut letters = first.chars();
    let initial = letters.next()?;
    Some(initial.to_uppercase().chain(letters).collect())
}

/// Whether a name is written as "Петров Иван Сергеевич", with the father's name
/// last, or as "MARTIN Jean".
fn begins_with_family(words: &[String]) -> bool {
    let capitals = |word: &str| word.chars().all(|c| !c.is_alphabetic() || c.is_uppercase());
    match words {
        [_, _, last]
            if ["вич", "вна", "ична"]
                .iter()
                .any(|end| last.to_lowercase().ends_with(end)) =>
        {
            true
        }
        [first, next, ..] => capitals(first) && !capitals(next),
        _ => false,
    }
}

/// Chinese, Japanese and Korean write the family name first, often without a
/// space after it.
fn is_east_asian(c: char) -> bool {
    matches!(c,
        '\u{1100}'..='\u{11FF}' | '\u{2E80}'..='\u{9FFF}' | '\u{A960}'..='\u{A97F}'
        | '\u{AC00}'..='\u{D7FF}' | '\u{F900}'..='\u{FAFF}' | '\u{FF66}'..='\u{FFDC}'
        | '\u{20000}'..='\u{3FFFF}')
}

/// Whether people here put the family name first, also in Latin letters, by
/// the languages Windows is set to.
#[cfg(windows)]
fn family_name_first() -> bool {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;

    let mut buffer = [0u16; 85];
    // SAFETY: Windows writes no more than the buffer holds.
    let length = unsafe { GetUserDefaultLocaleName(&mut buffer) }.max(1) as usize;
    let format = String::from_utf16_lossy(&buffer[..length - 1]);
    [Some(format), i18n::system_tag()]
        .iter()
        .flatten()
        .any(|tag| puts_family_name_first(tag))
}

#[cfg(not(windows))]
fn family_name_first() -> bool {
    false
}

#[cfg(any(windows, test))]
fn puts_family_name_first(tag: &str) -> bool {
    let language = tag.split(['-', '_']).next().unwrap_or_default();
    ["hu", "ja", "ko", "vi", "zh"].contains(&language.to_ascii_lowercase().as_str())
}

/// Whether this is a laptop: it has a battery to work on, not one that only
/// bridges a power cut.
#[cfg(windows)]
fn has_battery() -> bool {
    use windows::Win32::System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES};

    let mut power = SYSTEM_POWER_CAPABILITIES::default();
    // SAFETY: Windows fills in the struct it is given.
    let known = unsafe { GetPwrCapabilities(&mut power) }.as_bool();
    known && power.SystemBatteriesPresent.as_bool() && !power.BatteriesAreShortTerm.as_bool()
}

#[cfg(not(windows))]
fn has_battery() -> bool {
    false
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

    fn owner(first_name: Option<&str>, laptop: bool) -> Owner {
        Owner {
            first_name: first_name.map(str::to_string),
            laptop,
        }
    }

    #[test]
    fn a_windows_pc_is_suggested_its_owners_first_name() {
        for lang in Lang::ALL {
            let pc = suggestion(lang, &owner(Some("Sam"), false));
            let laptop = suggestion(lang, &owner(Some("Sam"), true));
            assert!(pc.contains("Sam") && laptop.contains("Sam"));
            assert_ne!(pc, laptop, "{lang:?}");
        }
        assert_eq!(suggestion(Lang::En, &owner(Some("Sam"), false)), "Sam's PC");
        assert_eq!(
            suggestion(Lang::En, &owner(Some("Sam"), true)),
            "Sam's laptop"
        );
        assert_eq!(
            suggestion(Lang::De, &owner(Some("Sam"), false)),
            "PC von Sam"
        );
        for (name, pc, laptop) in [
            ("Sam", "PC de Sam", "PC portable de Sam"),
            ("Antoine", "PC d’Antoine", "PC portable d’Antoine"),
            ("Élodie", "PC d’Élodie", "PC portable d’Élodie"),
        ] {
            assert_eq!(suggestion(Lang::Fr, &owner(Some(name), false)), pc);
            assert_eq!(suggestion(Lang::Fr, &owner(Some(name), true)), laptop);
        }
        for laptop in [true, false] {
            assert_eq!(suggestion(Lang::En, &owner(None, laptop)), network_name());
        }
    }

    #[test]
    fn the_first_name_is_only_ever_a_persons_first_name() {
        for (account, name) in [
            ("Sam Miller", "Sam"),
            ("Miller, Sam J.", "Sam"),
            ("Miller, Dr. Sam", "Sam"),
            ("sam", "Sam"),
            ("john.smith", "John"),
            ("john_smith2", "John"),
            ("Dr. Sam Miller", "Sam"),
            ("Prof. Dr.-Ing. Sam Miller", "Sam"),
            ("Frau Kim Weber", "Kim"),
            ("Jean-Luc Martin", "Jean-Luc"),
            ("élodie", "Élodie"),
            ("سامي حداد", "سامي"),
            ("श्री राम शर्मा", "राम"),
            ("Иван Петров", "Иван"),
            ("Иван Сергеевич Петров", "Иван"),
            ("Петров, Иван Сергеевич", "Иван"),
            ("Dr. med. Anna Weber", "Anna"),
            ("Mag. Karin Huber", "Karin"),
            ("Lic. Ana Torres", "Ana"),
            ("Señora Ana García", "Ana"),
            ("MARTIN, Jean", "Jean"),
            ("SAM MILLER", "SAM"),
        ] {
            assert_eq!(first_name(account, false).as_deref(), Some(name));
        }
        for nobody in [
            "",
            " ",
            "1234",
            "J. Smith",
            "Dr. Miller",
            "Herr Weber",
            "Dr.",
        ] {
            assert_eq!(first_name(nobody, false), None, "{nobody:?}");
        }
        // Accounts as Windows and people call them.
        let accounts = "User | user1 | admin | HP | WDAGUtilityAccount | defaultuser0 | Usuario | \
            Administrador | Usuário | Convidado | Benutzer | Gast | Utilisateur | Invité | \
            Пользователь | Гость | المستخدم | ضيف | उपयोगकर्ता | अतिथि | ユーザー | 管理者 | 用户 | \
            来宾 | 사용자 | 관리자";
        // More than one person, or none.
        let others = "The Miller Family | The Boss | Familie Weber | Familia García | Acme Corp | \
            Weber GmbH | Sam & Kim | My Laptop | Sam+Kim | Praxis Dr. Weber | Kanzlei Huber | \
            Student | LocalAdmin | Señora García";
        // Its first word is no name.
        let compound = "عبد الله حداد";
        // Family name and first name can't be told apart.
        let family_first = "王小明 | 김민수 | 山田 太郎 | やまだ たろう | Петров Иван Сергеевич | \
            Петрова Анна Сергеевна | Петрова Анна Ильинична | MARTIN Jean | Dr. MARTIN Jean Luc";
        for nobodies in [accounts, others, compound, family_first] {
            for nobody in nobodies.split(" | ") {
                assert_eq!(first_name(nobody, false), None, "{nobody:?}");
            }
        }
        for tag in ["hu-HU", "hu", "ja-JP", "zh-Hant-TW", "ko-KR", "vi-VN"] {
            assert!(puts_family_name_first(tag));
        }
        assert!(!puts_family_name_first("en-US") && !puts_family_name_first(""));
        assert_eq!(first_name("Nagy Péter", true), None);
        assert_eq!(first_name("Nagy, Péter", true).as_deref(), Some("Péter"));
    }

    #[test]
    fn the_first_real_name_of_the_account_decides() {
        let name = |accounts: &[&str]| {
            let accounts: Vec<_> = accounts.iter().map(|name| name.to_string()).collect();
            owners_name(&accounts, false)
        };
        assert_eq!(name(&["Sam Miller", "samue"]).as_deref(), Some("Sam"));
        let unnamed = ["", "WORK\\sam", "sam@example.com", "sam"];
        assert_eq!(name(&unnamed).as_deref(), Some("Sam"));
        // Not "Mille's PC".
        assert_eq!(name(&["The Miller Family", "mille"]), None);
        assert_eq!(name(&[]), None);
    }

    /// As on a company's PC whose domain doesn't answer.
    #[test]
    fn a_new_language_never_waits_for_windows_to_name_the_owner() {
        static OWNER: OnceLock<Owner> = OnceLock::new();
        let (asks, asked) = std::sync::mpsc::channel();
        let (answer, domain) = std::sync::mpsc::channel();
        let computer = Arc::new(ComputerName::default());
        computer.suggest_after(Lang::En, &OWNER, move || {
            asks.send(()).unwrap();
            domain.recv().unwrap();
            owner(Some("Sam"), false)
        });
        asked.recv().unwrap();
        computer.suggest_after(Lang::De, &OWNER, || unreachable!());
        computer.suggest_after(Lang::Fr, &OWNER, || unreachable!());
        let mut seen = 0;
        answer.send(()).unwrap();
        assert!(computer.wait_for_change(&mut seen, Duration::from_secs(60)));
        assert_eq!(computer.shown(), "PC de Sam", "in the last language");
        computer.suggest_after(Lang::De, &OWNER, || unreachable!());
        assert_eq!(computer.shown(), "PC von Sam", "known from now on");
    }

    /// Also one that is the computer's own name, which is the suggestion
    /// until the owner is known.
    #[test]
    fn a_saved_name_is_kept_as_it_is() {
        static OWNER: OnceLock<Owner> = OnceLock::new();
        OWNER.get_or_init(|| owner(Some("Sam"), false));
        let own = network_name();
        for _start in 0..2 {
            let computer = Arc::new(ComputerName::default());
            computer.restore(Some(&own));
            assert_eq!(computer.chosen().as_ref(), Some(&own));
            computer.suggest_after(Lang::En, &OWNER, || unreachable!());
            assert_eq!(computer.shown(), own);
            assert_eq!(computer.chosen().as_ref(), Some(&own));
            // Typed again, it is still another one than the suggestion.
            computer.choose(&own);
            assert_eq!(computer.chosen().as_ref(), Some(&own));
        }
        for nothing in [None, Some(""), Some("\u{200B}")] {
            let computer = ComputerName::default();
            computer.restore(nothing);
            assert_eq!(computer.chosen(), None);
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
        for back in ["", " \n", "\u{200B}", "\u{3164}", suggested.as_str()] {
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
