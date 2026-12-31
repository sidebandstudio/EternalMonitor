//! The window's language and its translated basics.
//!
//! Everything someone meets in normal use is translated: the pages, the small
//! window next to the clock, Check connection, Send feedback, updates, and
//! what the app says when something goes wrong. English in every language:
//! logs, the numbers on Performance, technical states (USB, sound), and messages from before the window opens. Fixed
//! terms are in `i18n/glossary.md` at the repository root, shared with the
//! iPad app, the installer and the website.
//!
//! Each language is a JSON file from English text to its translation,
//! compiled in. The English text is the key, so the source reads as it did
//! and an untranslated key shows in English. A widget showing a translation
//! reports it to UI Automation through [`automation`]: its English text as
//! the AutomationId, which scripts and tests find it by in every language,
//! and the translation, in reading order, as the name a screen reader says.

pub mod bidi;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{LazyLock, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Lang {
    En,
    Es,
    Ar,
    ZhHans,
    Hi,
    Ru,
    Ja,
    PtBr,
    Fr,
    De,
    Ko,
}

impl Lang {
    /// In the glossary's order, which is also the picker's.
    pub const ALL: [Lang; 11] = [
        Lang::En,
        Lang::Es,
        Lang::Ar,
        Lang::ZhHans,
        Lang::Hi,
        Lang::Ru,
        Lang::Ja,
        Lang::PtBr,
        Lang::Fr,
        Lang::De,
        Lang::Ko,
    ];

    /// The code saved in settings.json and written by the installer.
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Es => "es",
            Lang::Ar => "ar",
            Lang::ZhHans => "zh-Hans",
            Lang::Hi => "hi",
            Lang::Ru => "ru",
            Lang::Ja => "ja",
            Lang::PtBr => "pt-BR",
            Lang::Fr => "fr",
            Lang::De => "de",
            Lang::Ko => "ko",
        }
    }

    pub fn from_code(code: &str) -> Option<Lang> {
        Lang::ALL.into_iter().find(|lang| lang.code() == code)
    }

    /// The name the picker shows, in the language itself.
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Es => "Español",
            Lang::Ar => "العربية",
            Lang::ZhHans => "简体中文",
            Lang::Hi => "हिन्दी",
            Lang::Ru => "Русский",
            Lang::Ja => "日本語",
            Lang::PtBr => "Português (Brasil)",
            Lang::Fr => "Français",
            Lang::De => "Deutsch",
            Lang::Ko => "한국어",
        }
    }

    /// Arabic reads right to left; the window's layout stays left to right.
    pub fn is_rtl(self) -> bool {
        self == Lang::Ar
    }

    fn strings(self) -> &'static str {
        match self {
            Lang::En => include_str!("strings/en.json"),
            Lang::Es => include_str!("strings/es.json"),
            Lang::Ar => include_str!("strings/ar.json"),
            Lang::ZhHans => include_str!("strings/zh-Hans.json"),
            Lang::Hi => include_str!("strings/hi.json"),
            Lang::Ru => include_str!("strings/ru.json"),
            Lang::Ja => include_str!("strings/ja.json"),
            Lang::PtBr => include_str!("strings/pt-BR.json"),
            Lang::Fr => include_str!("strings/fr.json"),
            Lang::De => include_str!("strings/de.json"),
            Lang::Ko => include_str!("strings/ko.json"),
        }
    }
}

/// The saved `language` value for "System language". `None` means nothing
/// was picked in the app yet: then the installer's choice applies, if any.
pub const SYSTEM: &str = "system";

/// The language a saved choice shows: one picked in the app, the system's
/// for "System language", otherwise the installer's choice or the system's.
pub fn resolve(choice: Option<&str>) -> Lang {
    match choice {
        Some(SYSTEM) => system_language(),
        Some(code) => Lang::from_code(code).unwrap_or_else(default_language),
        None => default_language(),
    }
}

/// What applies before anything is picked in the app.
pub fn default_language() -> Lang {
    installer_language().unwrap_or_else(system_language)
}

/// The language picked in Setup, which it writes next to the exe (it runs
/// elevated, so it never writes the user's settings). Read once: Setup
/// replaces it only while the app is closed.
pub fn installer_language() -> Option<Lang> {
    static CHOICE: OnceLock<Option<Lang>> = OnceLock::new();
    *CHOICE.get_or_init(|| {
        let path = std::env::current_exe().ok()?.parent()?.join("language.txt");
        let text = std::fs::read_to_string(path).ok()?;
        Lang::from_code(text.trim())
    })
}

/// The Windows display language, or a Mac's first language, when it is one
/// of the eleven.
pub fn system_language() -> Lang {
    system_tag().map_or(Lang::En, |tag| from_system_tag(&tag))
}

/// A BCP 47 tag as the system gives it, e.g. `pt-PT` or `zh-Hant-TW`. Spanish
/// and Portuguese of any region map to the one variant there is, Traditional
/// Chinese to English.
pub fn from_system_tag(tag: &str) -> Lang {
    let tag = tag.replace('_', "-").to_ascii_lowercase();
    let mut parts = tag.split('-');
    let primary = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    match primary {
        "es" => Lang::Es,
        "pt" => Lang::PtBr,
        "ar" => Lang::Ar,
        "hi" => Lang::Hi,
        "ru" => Lang::Ru,
        "ja" => Lang::Ja,
        "fr" => Lang::Fr,
        "de" => Lang::De,
        "ko" => Lang::Ko,
        "zh" if rest.contains(&"hant") => Lang::En,
        "zh" if rest
            .iter()
            .any(|part| matches!(*part, "hans" | "cn" | "sg")) =>
        {
            Lang::ZhHans
        }
        _ => Lang::En,
    }
}

#[cfg(windows)]
pub(crate) fn system_tag() -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};

    let (mut count, mut len) = (0u32, 0u32);
    unsafe {
        GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, PWSTR::null(), &mut len).ok()?;
        let mut buffer = vec![0u16; len as usize];
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
        // A double-NUL-terminated list; the first is the display language.
        let end = buffer.iter().position(|&c| c == 0)?;
        Some(String::from_utf16_lossy(&buffer[..end])).filter(|tag| !tag.is_empty())
    }
}

/// The first of the languages chosen in System Settings, as an app without
/// its own list gets it.
#[cfg(target_os = "macos")]
pub(crate) fn system_tag() -> Option<String> {
    objc2_foundation::NSLocale::preferredLanguages()
        .firstObject()
        .map(|tag| tag.to_string())
}

#[cfg(target_os = "linux")]
pub(crate) fn system_tag() -> Option<String> {
    locale_tag(|key| std::env::var(key).ok())
}

#[cfg(target_os = "linux")]
fn locale_tag(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(&get)
        .find(|value| !value.is_empty());
    if matches!(locale.as_deref(), Some("C" | "POSIX")) {
        return None;
    }
    get("LANGUAGE")
        .and_then(|v| v.split(':').find(|s| !s.is_empty()).map(str::to_owned))
        .or(locale)
        .and_then(|v| v.split(['.', '@']).next().map(str::to_owned))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(crate) fn system_tag() -> Option<String> {
    None
}

// ── The owner's device ──────────────────────────────────────────────────────

/// Whose device a text is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Device {
    /// An iPad, at an app that only goes with iPads.
    Ipad,
    /// An iPad, though iPhones connect as well.
    IpadAmongOthers,
    Iphone,
    /// Nobody knows yet.
    Either,
}

impl Device {
    const ALL: [Self; 4] = [
        Self::Ipad,
        Self::IpadAmongOthers,
        Self::Iphone,
        Self::Either,
    ];

    pub fn of(iphone: bool) -> Self {
        if iphone {
            Self::Iphone
        } else {
            Self::Ipad
        }
    }

    fn at(index: u8) -> Self {
        Self::ALL[usize::from(index)]
    }

    /// `text`, about an iPad, about this device.
    fn text(self, lang: Lang, text: &str) -> String {
        match self {
            Self::Ipad | Self::IpadAmongOthers => text.to_string(),
            Self::Iphone => about_iphone(text),
            Self::Either => about_either(lang, text),
        }
    }
}

/// What is read where a text is about every device that may connect, when that
/// isn't iPads alone.
const EVERY_DEVICE: [(&str, &str); 21] = [
    (
        "Forget all iPads",
        "Forget all devices",
    ),
    (
        "Ask new iPads for a code",
        "Ask new devices for a code",
    ),
    (
        "Not needed. Ask new iPads for a code is off.",
        "Not needed. Ask new devices for a code is off.",
    ),
    (
        "A new iPad on Wi-Fi types it once.",
        "A new device on Wi-Fi types it once.",
    ),
    (
        "Connect another iPad",
        "Connect another device",
    ),
    (
        "Your iPads",
        "Your devices",
    ),
    (
        "A smaller size makes everything larger. Each iPad keeps its own.",
        "A smaller size makes everything larger. Each device keeps its own.",
    ),
    (
        "Any iPad on your network can now connect and use this PC's mouse and keyboard. Turn this on unless every device on your network is yours.",
        "Any device on your network can now connect and use this PC's mouse and keyboard. Turn this on unless every device on your network is yours.",
    ),
    (
        "The network iPads connect over. A cable always works.",
        "The network your devices connect over. A cable always works.",
    ),
    (
        "This PC can't read its list of iPads",
        "This PC can't read its list of devices",
    ),
    (
        "Start over, then pair each iPad again. Your settings stay as they are.",
        "Start over, then pair each device again. Your settings stay as they are.",
    ),
    (
        "Let older iPad apps connect",
        "Let older app versions connect",
    ),
    (
        "They can't connect privately yet. This turns off by itself once all your iPads have a newer app.",
        "They can't connect privately yet. This turns off by itself once all your devices have a newer app.",
    ),
    (
        "They can't connect privately. Update EternalMonitor on the iPad, then it connects.",
        "They can't connect privately. Update EternalMonitor on that device, then it connects.",
    ),
    (
        "Older iPad apps share one key. iPads that will ask for the code once more: {number}",
        "Older app versions share one key. Devices that will ask for the code once more: {number}",
    ),
    (
        "Older iPad apps can't connect any more",
        "Older app versions can't connect any more",
    ),
    (
        "Update EternalMonitor on the iPad, then it connects. Settings can let older apps in for 30 more days.",
        "Update EternalMonitor on that device, then it connects. Settings can let older apps in for 30 more days.",
    ),
    (
        "Another iPad wants to connect",
        "Another device wants to connect",
    ),
    (
        "An iPad with an older app wants to connect",
        "A device with an older app wants to connect",
    ),
    (
        "Older iPad apps can connect for 30 days",
        "Older app versions can connect for 30 days",
    ),
    (
        "Now connect again on the iPad.",
        "Now connect again on that device.",
    ),
];

/// `text`, about an iPad, about an iPhone. No language translates or inflects
/// either name. Korean's particles follow the word's last sound, so they
/// change with it. A text that names both devices is about either.
fn about_iphone(text: &str) -> String {
    let mut text = text.to_string();
    if text.contains("iPhone") {
        return text;
    }
    for (after, instead) in [
        ("를", "을"),
        ("가", "이"),
        ("는", "은"),
        ("와", "과"),
        ("로", "으로"),
        ("든", "이든"),
    ] {
        text = text.replace(&format!("iPad{after}"), &format!("iPhone{instead}"));
    }
    text.replace("iPad", "iPhone")
}

/// `text`, about an iPad, about an iPhone or an iPad. The iPad stays last, so
/// that what follows it still fits.
fn about_either(lang: Lang, text: &str) -> String {
    if text.contains("iPhone") {
        return text.to_string();
    }
    let either = match lang {
        Lang::En => "iPhone or iPad",
        Lang::Es => "iPhone o iPad",
        Lang::De => "iPhone oder iPad",
        Lang::Fr | Lang::PtBr => "iPhone ou iPad",
        Lang::Ru => "iPhone или iPad",
        Lang::Ar => "iPhone أو iPad",
        Lang::Hi => "iPhone या iPad",
        Lang::Ja => "iPhoneまたはiPad",
        Lang::Ko => "iPhone 또는 iPad",
        Lang::ZhHans => "iPhone 或 iPad",
    };
    // English, German and Brazilian Portuguese use an -s for both
    // names. Expand each plural separately from any singular in the line.
    let plural = match lang {
        Lang::En => "iPhones or iPads",
        Lang::De => "iPhones oder iPads",
        Lang::PtBr => "iPhones ou iPads",
        _ => return text.replace("iPad", either),
    };
    if !text.contains("iPads") {
        return text.replace("iPad", either);
    }
    text.split("iPads")
        .map(|part| part.replace("iPad", either))
        .collect::<Vec<_>>()
        .join(plural)
}

// ── Tables ──────────────────────────────────────────────────────────────────

struct Table {
    /// Key → the text as drawn (Arabic in visual order, see `bidi`).
    shown: HashMap<&'static str, &'static str>,
    /// Key → the text in reading order.
    logical: HashMap<&'static str, &'static str>,
    /// Drawn text → key, for automation ids and Arabic wrapping.
    keys: HashMap<&'static str, &'static str>,
    /// Drawn text that more than one key translates to.
    shared: HashSet<&'static str>,
}

fn parse(json: &str) -> BTreeMap<String, String> {
    serde_json::from_str(json).expect("the compiled-in strings are valid JSON")
}

/// The table of `lang` about the owner's device.
fn table(lang: Lang) -> &'static Table {
    table_about(lang, DEVICE.with(Cell::get))
}

/// The table of `lang` about `device`.
fn table_about(lang: Lang, device: Device) -> &'static Table {
    static TABLES: [[OnceLock<Table>; 4]; 11] = [const { [const { OnceLock::new() }; 4] }; 11];
    let index = Lang::ALL.iter().position(|l| *l == lang).unwrap_or(0);
    TABLES[index][device as usize].get_or_init(|| {
        // Built once per language and kept for the process: a few kilobytes.
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        let mut table = Table {
            shown: HashMap::new(),
            logical: HashMap::new(),
            keys: HashMap::new(),
            shared: HashSet::new(),
        };
        let strings = parse(lang.strings());
        for (key, value) in &strings {
            let value = match EVERY_DEVICE.iter().find(|(ipads, _)| ipads == key) {
                Some((_, devices)) if device != Device::Ipad => strings[*devices].clone(),
                _ => device.text(lang, value),
            };
            let key = leak(key.clone());
            let shown = if lang.is_rtl() {
                leak(bidi::visual(&value))
            } else {
                leak(value.clone())
            };
            table.logical.insert(key, leak(value));
            table.shown.insert(key, shown);
            if table.keys.insert(shown, key).is_some() {
                table.shared.insert(shown);
            }
        }
        table
    })
}

thread_local! {
    // The window draws on one thread. Per thread, so the unit tests that
    // change it do not race each other.
    static ACTIVE: Cell<Lang> = const { Cell::new(Lang::En) };
    static DEVICE: Cell<Device> = const { Cell::new(Device::Ipad) };
    // The device is another than the owner's: inside [`about_device`].
    static ASIDE: Cell<bool> = const { Cell::new(false) };
    // Drawn text this pass → its English and its reading order, where the
    // tables cannot tell: [`trf`] text with its values filled in, a text about
    // another device than the owner's, and a translation two keys share, by
    // the key it was last drawn for. Cleared by [`begin_pass`].
    static DRAWN: RefCell<HashMap<String, (String, String)>> = RefCell::new(HashMap::new());
}

/// The language the window draws in.
pub fn active() -> Lang {
    ACTIVE.with(Cell::get)
}

/// Use the current window language on the capture worker. Do not change
/// the preference of the GUI thread or another worker.
#[cfg(target_os = "linux")]
pub(crate) fn with_window_language<T>(render: impl FnOnce() -> T) -> T {
    let before = ACTIVE.with(|value| value.replace(window()));
    let text = render();
    ACTIVE.with(|value| value.set(before));
    text
}

/// Text that another thread shows for the window, such as the Linux tray's
/// menu: in `lang` and about `device`, as the window would draw it. That
/// thread's own language and device are kept.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn as_the_window<T>(lang: Lang, device: Device, render: impl FnOnce() -> T) -> T {
    let before = (
        ACTIVE.with(|value| value.replace(lang)),
        DEVICE.with(|value| value.replace(device)),
    );
    let text = render();
    ACTIVE.with(|value| value.set(before.0));
    DEVICE.with(|value| value.set(before.1));
    text
}

/// Draws in `lang` from now on. Its fonts must already be installed.
pub fn activate(lang: Lang) {
    ACTIVE.with(|active| active.set(lang));
    WINDOW.store(lang as usize, Ordering::Relaxed);
}

/// The language the window was last told to draw in, on any thread.
static WINDOW: AtomicUsize = AtomicUsize::new(Lang::En as usize);

/// The window's language, for text that another thread shows.
pub fn window() -> Lang {
    let window = WINDOW.load(Ordering::Relaxed);
    let is_it = |lang: &Lang| *lang as usize == window;
    Lang::ALL.into_iter().find(is_it).unwrap_or(Lang::En)
}

/// Whose device the texts are about from now on.
pub fn set_device(device: Device) {
    DEVICE.with(|now| now.set(device));
    WINDOW_DEVICE.store(device as u8, Ordering::Relaxed);
}

static WINDOW_DEVICE: AtomicU8 = AtomicU8::new(Device::Ipad as u8);

/// Whom the window's texts are for, for text that another thread shows.
pub fn window_device() -> Device {
    Device::at(WINDOW_DEVICE.load(Ordering::Relaxed))
}

/// What `text` gives about `device`, which need not be the owner's: another
/// one that pairs, or one that was used before.
pub fn about_device<T>(device: Device, text: impl FnOnce() -> T) -> T {
    let (owner, aside) = (DEVICE.replace(device), ASIDE.replace(true));
    let text = text();
    DEVICE.set(owner);
    ASIDE.set(aside);
    text
}

pub fn is_rtl() -> bool {
    active().is_rtl()
}

/// `key` in the active language, as drawn, about the owner's device. English
/// when untranslated.
pub fn tr(key: &'static str) -> &'static str {
    match active() {
        Lang::En if DEVICE.with(Cell::get) == Device::Ipad => key,
        lang => {
            let table = table(lang);
            let shown = table.shown.get(key).copied().unwrap_or(key);
            if table.shared.contains(shown) || ASIDE.with(Cell::get) {
                remember(shown, key, table.logical.get(key).copied().unwrap_or(key));
            }
            shown
        }
    }
}

/// `key` in `lang` and in reading order, for text drawn outside the window.
/// English when untranslated.
#[cfg(target_os = "macos")]
pub(crate) fn text(lang: Lang, key: &'static str) -> &'static str {
    match lang {
        Lang::En => key,
        lang => table(lang).logical.get(key).copied().unwrap_or(key),
    }
}

fn remember(shown: &str, english: &str, logical: &str) {
    DRAWN.with(|drawn| {
        drawn.borrow_mut().insert(
            shown.to_string(),
            (english.to_string(), logical.to_string()),
        )
    });
}

/// Forgets the text [`tr`] and [`trf`] drew in the last pass. The window
/// calls it as each pass begins.
pub fn begin_pass() {
    DRAWN.with(|drawn| drawn.borrow_mut().clear());
}

/// [`tr`] with `{name}` placeholders filled in. In Arabic each value is
/// isolated, so a device name or a number keeps its own order.
pub fn trf(key: &str, args: &[(&str, &str)]) -> String {
    let lang = active();
    // A translation is given as it is drawn.
    let read: Vec<_> = args
        .iter()
        .map(|(name, value)| (*name, logical(value).unwrap_or(value)))
        .collect();
    let text = spoken(lang, key, &read);
    let english = filled(key, args);
    let shown = if lang.is_rtl() {
        bidi::visual(&text)
    } else {
        text.clone()
    };
    remember(&shown, &english, &text);
    shown
}

/// `key` in `lang` with its placeholders filled in, in reading order: for a
/// device, which can speak another language than the window and lays out
/// Arabic itself.
pub fn spoken(lang: Lang, key: &str, args: &[(&str, &str)]) -> String {
    if !lang.is_rtl() {
        return text_in(lang, key, args);
    }
    let apart: Vec<_> = args
        .iter()
        .map(|(name, value)| (*name, format!("{}{value}{}", bidi::FSI, bidi::PDI)))
        .collect();
    let args: Vec<_> = apart
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    text_in(lang, key, &args)
}

/// `name`, which may be in Arabic, for a value of [`trf`]. In an Arabic
/// window that puts it in order itself.
pub fn name_in_text(name: &str) -> String {
    if is_rtl() {
        name.to_string()
    } else {
        bidi::visual_name(name)
    }
}

/// [`spoken`] with nothing around the values, for text that is kept.
pub fn text_in(lang: Lang, key: &str, args: &[(&str, &str)]) -> String {
    filled(table(lang).logical.get(key).copied().unwrap_or(key), args)
}

fn filled(text: &str, args: &[(&str, &str)]) -> String {
    let mut text = text.to_string();
    for (name, value) in args {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    text
}

/// `text`, which comes with a release instead of the tables, as drawn, and
/// `english`, its English. Both are about the owner's device.
pub fn given(text: &str, english: &str) -> String {
    let device = DEVICE.with(Cell::get);
    let (text, english) = (device.text(active(), text), device.text(Lang::En, english));
    let shown = if is_rtl() {
        bidi::visual(&text)
    } else {
        text.clone()
    };
    remember(&shown, &english, &text);
    shown
}

/// How many fixes there are, "4 small things", as drawn.
pub fn fixes(count: usize) -> String {
    given(&fixes_in(active(), count), &fixes_in(Lang::En, count))
}

fn fixes_in(lang: Lang, count: usize) -> String {
    type Forms = BTreeMap<String, String>;
    static WORDS: LazyLock<BTreeMap<String, BTreeMap<String, Forms>>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("../../../i18n/whats-new/words.json"))
            .expect("the compiled-in words are valid JSON")
    });
    let forms = &WORDS["fixes"][lang.code()];
    let form = forms
        .get(plural(lang, count))
        .unwrap_or_else(|| &forms["other"]);
    form.replace("{n}", &count.to_string())
}

/// The plural form a whole number takes, by its name in Unicode's CLDR.
/// Languages with one form have only "other".
fn plural(lang: Lang, n: usize) -> &'static str {
    let (last, last_two) = (n % 10, n % 100);
    match lang {
        Lang::Fr | Lang::PtBr | Lang::Hi if n < 2 => "one",
        Lang::En | Lang::Es | Lang::De if n == 1 => "one",
        Lang::Ru if last == 1 && last_two != 11 => "one",
        Lang::Ru if (2..=4).contains(&last) && !(12..=14).contains(&last_two) => "few",
        Lang::Ru => "many",
        Lang::Ar => match (n, last_two) {
            (1, _) => "one",
            (2, _) => "two",
            (_, 3..=10) => "few",
            (_, 11..=99) => "many",
            _ => "other",
        },
        _ => "other",
    }
}

/// Sentences that [`tr`] and [`trf`] gave, one after the other. In Arabic they
/// can't be joined as drawn: the first would end up on the left.
pub fn join(sentences: &[&str]) -> String {
    let lang = active();
    let (english, written): (Vec<_>, Vec<_>) = sentences
        .iter()
        .map(|part| lookup(part).unwrap_or_else(|| (part.to_string(), part.to_string())))
        .unzip();
    let gap = match lang {
        Lang::ZhHans | Lang::Ja => "",
        _ => " ",
    };
    let text = written.join(gap);
    let shown = if lang.is_rtl() {
        bidi::visual(&text)
    } else {
        text.clone()
    };
    remember(&shown, &english.join(" "), &text);
    shown
}

/// The table with the translation `shown`, and its key. It may be about
/// another device than the owner's, see [`about_device`].
fn translation(shown: &str) -> Option<(&'static Table, &'static str)> {
    let owner = std::iter::once(DEVICE.with(Cell::get));
    owner.chain(Device::ALL).find_map(|device| {
        let table = table_about(active(), device);
        Some((table, *table.keys.get(shown)?))
    })
}

/// The English of `shown` and its reading order, when it is a translation.
fn lookup(shown: &str) -> Option<(String, String)> {
    DRAWN
        .with(|drawn| drawn.borrow().get(shown).cloned())
        .or_else(|| {
            let (table, key) = translation(shown)?;
            let logical = table.logical.get(key).copied().unwrap_or(key);
            Some((key.to_string(), logical.to_string()))
        })
}

/// What UI Automation reads for a widget showing a translation.
#[derive(Debug, PartialEq, Eq)]
pub struct Automation {
    /// The English text: the AutomationId, the same in every language and
    /// the widget's name in English.
    pub id: String,
    /// The text as shown, in reading order: the name a screen reader says.
    pub name: String,
}

/// How UI Automation reads a widget that shows `shown`, in any language,
/// English included. `None` for text that is never translated. Text joined
/// with " · ", such as a status line, is read part by part.
pub fn automation(shown: &str) -> Option<Automation> {
    if let Some((id, name)) = lookup(shown) {
        return Some(Automation { id, name });
    }
    if !shown.contains('·') {
        return None;
    }
    let (mut ids, mut names, mut found) = (Vec::new(), Vec::new(), false);
    for part in shown.split('·') {
        match lookup(part.trim()) {
            Some((id, name)) => {
                found = true;
                ids.push(part.replace(part.trim(), &id));
                names.push(part.replace(part.trim(), &name));
            }
            None => {
                ids.push(part.to_string());
                names.push(part.to_string());
            }
        }
    }
    found.then(|| Automation {
        id: ids.join("·"),
        name: names.join("·"),
    })
}

/// `shown` in reading order, when it is a right-to-left translation; for
/// widgets that wrap it (see [`bidi::wrap`]).
pub fn logical(shown: &str) -> Option<&'static str> {
    if !is_rtl() {
        return None;
    }
    let (table, key) = translation(shown)?;
    table.logical.get(key).copied()
}

/// `shown`, right-to-left text [`tr`] or [`trf`] drew, in reading order;
/// for widgets that cut it short (see [`bidi::truncate`]).
pub fn reading_order(shown: &str) -> Option<String> {
    if !is_rtl() {
        return None;
    }
    DRAWN
        .with(|drawn| {
            drawn
                .borrow()
                .get(shown)
                .map(|(_, logical)| logical.clone())
        })
        .or_else(|| logical(shown).map(str::to_string))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    /// Every translation in `lang`'s file.
    pub fn values(lang: Lang) -> Vec<String> {
        parse(lang.strings()).into_values().collect()
    }
}
