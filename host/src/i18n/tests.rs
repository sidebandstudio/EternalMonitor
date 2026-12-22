use std::collections::{BTreeMap, BTreeSet};

use super::bidi::{self, visual};
use super::*;

fn strings(lang: Lang) -> BTreeMap<String, String> {
    parse(lang.strings())
}

/// `{name}` placeholders, in order.
fn placeholders(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        let Some(end) = rest[start..].find('}') else {
            break;
        };
        found.push(&rest[start..start + end + 1]);
        rest = &rest[start + end + 1..];
    }
    found.sort_unstable();
    found
}

/// English keys whose translations come in a separate pass. Until then
/// every language shows them in English. A language that has one already
/// is checked like any other key.
const AWAITING_TRANSLATION: &[&str] = &[
    "Another program was in the way",
    "Another video format",
    "Another way to make the video",
    "Apple Devices didn't open",
    "Apple Devices is installed",
    "Apple Devices is open",
    "Check again",
    "Check {number} of {total}. You can keep working.",
    "Click Yes in the window that comes up. This goes on by itself.",
    "Click Yes when Windows asks.",
    "Close the screen recorder or the meeting. The picture comes back by itself.",
    "Connect your iPad first, then try again.",
    "Connect your iPad first. The second screen starts with it.",
    "Connection to the iPad",
    "Continue",
    "Didn't help",
    "Didn't start",
    "Don't send",
    "Download installer",
    "Download the EternalMonitor installer and run it again. It puts the driver back.",
    "Draw",
    "EternalMonitor is running",
    "EternalMonitor makes the video another way now",
    "EternalMonitor now uses the {card}",
    "EternalMonitor on this PC is too old for your iPad",
    "EternalMonitor on your iPad is too old for this PC",
    "EternalMonitor opens again in a moment.",
    "EternalMonitor restarts on the {card}. It goes back if that doesn't help.",
    "EternalMonitor restarts once more.",
    "EternalMonitor uses another video format now",
    "EternalMonitor uses the other graphics card",
    "Everything is back how it was",
    "Everything is back how it was. Send it to us and a person will look.",
    "Everything we checked is already in the report.",
    "Fix a problem",
    "Fixed. The picture is smooth again",
    "Fixed. Your iPad can reach this PC",
    "Fixed. Your second screen is back",
    "Found",
    "Froze again",
    "Get Apple Devices from the Microsoft Store, then try again.",
    "Hide the report",
    "If your iPad asks, tap Trust. Then open EternalMonitor on it.",
    "In Windows' settings, open System, Display, Graphics. Choose EternalMonitor there and pick the other graphics card.",
    "Include names and addresses",
    "Install it from the page that opened. This goes on by itself.",
    "Installed",
    "Is the picture right now?",
    "It is a little less sharp than before.",
    "It is blocking your iPad",
    "It is on",
    "It looks the same as before.",
    "It needs Windows 11 or a newer Windows 10. Mirror works as usual.",
    "It started over, nothing else changed.",
    "It stopped {number} times in the last minute.",
    "It uses the cable.",
    "It uses your Wi-Fi.",
    "It was blocking your iPad",
    "It was turned off",
    "It's still not right",
    "Just connect",
    "Lets your iPad in",
    "Look at your iPad and move something on it.",
    "Looking for the problem",
    "Lowering the quality",
    "Make sure your iPad uses the same Wi-Fi. Still stuck? Send this to us and a person will look.",
    "Mirror my PC",
    "Move closer to your Wi-Fi router, or plug the iPad in with a cable.",
    "Move the pointer past the edge of this screen to get to it.",
    "Move windows across the edge of this screen.",
    "Needs you",
    "No email opened? Write to {address} and paste it there.",
    "No picture",
    "No screen is on",
    "No stops for 30 seconds",
    "Not checked",
    "Not tried",
    "Nothing is wrong on this PC",
    "Now allowed",
    "Now on",
    "Now open",
    "Open Apple Devices from the Start menu and keep it open. Then try again.",
    "Open the laptop or turn a screen on. The picture comes back by itself.",
    "Other apps are recording this screen",
    "Pick the closest one. We'll check it and fix what we can.",
    "Picture keeps freezing",
    "Plug it in and unlock it. If it is plugged in, try another cable: some only charge.",
    "Press Send in your email app. Thank you!",
    "Press Windows key + P now and choose Extend.",
    "Putting your graphics card back",
    "Rather talk to a person?",
    "Restart and try it",
    "Restart the PC if its screen is still dark. Until this is solved, use Mirror.",
    "Restarting the picture",
    "Run the EternalMonitor installer again. It sets up the firewall.",
    "Save your work and restart the PC.",
    "Save your work and restart the PC. Then connect your iPad again.",
    "Second screen driver",
    "Second screen isn't chosen",
    "Second screen size is now {size}",
    "See the report",
    "Send it to us and a person will look.",
    "Send report",
    "Sign in at the PC itself. The picture comes back by itself.",
    "Smooth for 30 seconds",
    "Someone uses this PC from afar",
    "Something else",
    "Starting it again",
    "Starting it at a smaller size",
    "Stop puts your graphics card back, and EternalMonitor restarts.",
    "Streaming is on",
    "Strong",
    "Tap this PC on your iPad to carry on.",
    "Text is a little larger than before.",
    "The Microsoft Store opens. You can keep using your PC.",
    "The cable doesn't work",
    "The cable is plugged in",
    "The connection to your iPad is weak",
    "The email holds the short version. The full report is copied: paste it in too.",
    "The graphics driver doesn't answer",
    "The larger one didn't start",
    "The other graphics card",
    "The picture freezes, lags or looks wrong",
    "The picture keeps freezing",
    "The picture quality is lower now",
    "The second screen doesn't appear",
    "The second screen isn't installed",
    "The second screen's driver has a problem",
    "The second screen's driver stopped answering",
    "The two apps fit together",
    "This PC can't add a second screen",
    "This PC has two",
    "This PC is on a network",
    "This PC shows your iPad something else now.",
    "This PC turns its own screen off for a second one",
    "Try the other graphics card?",
    "Trying the other graphics card",
    "Turn that off under Firewall & network protection, or use a cable.",
    "Undo",
    "Undo restarts EternalMonitor.",
    "Unlock it or answer the question. The picture comes back by itself.",
    "Unlock your iPad and tap Trust if it asks. Then unplug the cable and plug it in again.",
    "Update EternalMonitor",
    "Update it here, then connect again.",
    "Update it on the iPad, then connect again.",
    "Use Mirror",
    "Use Second screen",
    "Use a cable",
    "Use a second screen",
    "Wait a moment. The picture comes back by itself.",
    "Watching the picture for 30 seconds",
    "We couldn't fix this one",
    "Weak",
    "What were you trying to do?",
    "What's going wrong?",
    "Windows Firewall",
    "Windows Firewall didn't take the change",
    "Windows Firewall now allows EternalMonitor",
    "Windows asks for your permission once. You can keep using your PC.",
    "Windows blocks every connection to this PC",
    "Windows blocks the second screen's driver",
    "Windows can't talk to your iPad yet",
    "Windows didn't change it",
    "Windows doesn't see an iPad on a cable",
    "Windows is changing the display",
    "Windows shares the screen",
    "Windows will ask for your permission",
    "Windows won't share the screen from this graphics card",
    "Works",
    "You can start this again any time.",
    "Your PC is locked or asks you something",
    "Your PC now uses its other graphics card for EternalMonitor.",
    "Your PC works a little harder for it now.",
    "Your cable is ready",
    "Your graphics card makes the video again.",
    "Your iPad is connected",
    "Your iPad isn't connected",
    "Your iPad on the cable",
    "Your report is ready to send",
    "Your second screen is on",
];

#[test]
fn every_language_has_exactly_the_english_keys_and_placeholders() {
    let english = strings(Lang::En);
    for (key, value) in &english {
        assert_eq!(key, value, "en.json maps each key to itself");
    }
    for key in AWAITING_TRANSLATION {
        assert!(english.contains_key(*key), "{key:?} is not an English key");
    }
    for lang in Lang::ALL {
        let translated = strings(lang);
        let missing: Vec<_> = english
            .keys()
            .filter(|k| !translated.contains_key(*k) && !AWAITING_TRANSLATION.contains(&k.as_str()))
            .collect();
        let extra: Vec<_> = translated
            .keys()
            .filter(|k| !english.contains_key(*k))
            .collect();
        assert!(missing.is_empty(), "{} lacks {missing:?}", lang.code());
        assert!(
            extra.is_empty(),
            "{} has keys English lacks: {extra:?}",
            lang.code()
        );
        for (key, value) in &translated {
            assert_eq!(
                placeholders(key),
                placeholders(value),
                "{}: placeholders differ in {key:?}",
                lang.code()
            );
            assert!(
                !value.trim().is_empty(),
                "{}: {key:?} is empty",
                lang.code()
            );
        }
    }
}

/// Automation names come from mapping shown text back to its key, so no two
/// keys may share a translation.
#[test]
fn translations_are_unique_within_a_language() {
    for lang in Lang::ALL {
        let mut seen = BTreeMap::new();
        for (key, value) in strings(lang) {
            if let Some(other) = seen.insert(value.clone(), key.clone()) {
                panic!("{}: {other:?} and {key:?} both read {value:?}", lang.code());
            }
        }
    }
}

/// Every `tr("…")` in the source has a key, and every key is still used.
#[test]
fn the_source_and_the_english_file_agree() {
    let english = strings(Lang::En);
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut literals = BTreeSet::new();
    let mut translated = BTreeSet::new();
    let pattern = regex::Regex::new(r#"\btrf?\(\s*"((?:[^"\\]|\\.)*)""#).unwrap();
    let literal = regex::Regex::new(r#""((?:[^"\\]|\\.)*)""#).unwrap();
    let mut stack = vec![src];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs")
                && path.file_name().is_some_and(|name| name != "tests.rs")
            {
                let text = std::fs::read_to_string(&path).unwrap();
                let unescape = |s: &str| s.replace("\\\"", "\"").replace("\\'", "'");
                translated.extend(pattern.captures_iter(&text).map(|c| unescape(&c[1])));
                literals.extend(literal.captures_iter(&text).map(|c| unescape(&c[1])));
            }
        }
    }
    let missing: Vec<_> = translated
        .iter()
        .filter(|k| !english.contains_key(*k))
        .collect();
    assert!(missing.is_empty(), "en.json lacks {missing:?}");
    let unused: Vec<_> = english.keys().filter(|k| !literals.contains(*k)).collect();
    assert!(unused.is_empty(), "no source uses {unused:?}");
}

/// The glossary's terms, shared with the iPad app, read the same here.
#[test]
fn glossary_terms_are_used_exactly() {
    let glossary = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../i18n/glossary.md"),
    )
    .unwrap();
    let mut header: Vec<String> = Vec::new();
    let mut checked = 0;
    for line in glossary.lines() {
        let cells: Vec<String> = line
            .trim()
            .trim_matches('|')
            .split('|')
            .map(|c| c.trim().to_string())
            .collect();
        if cells.first().is_some_and(|c| c == "English") {
            header = cells;
            continue;
        }
        if header.is_empty() || cells.len() != header.len() || cells[0].starts_with("---") {
            continue;
        }
        // "Mirror (mode)" is the key "Mirror".
        let key = cells[0].split(" (").next().unwrap_or_default();
        if !strings(Lang::En).contains_key(key) || AWAITING_TRANSLATION.contains(&key) {
            continue;
        }
        for (column, value) in header.iter().zip(&cells).skip(1) {
            let lang = Lang::from_code(column).expect("a glossary column is a language");
            assert_eq!(
                strings(lang)[key],
                *value,
                "{}: {key:?} must be the glossary's term",
                lang.code()
            );
            checked += 1;
        }
    }
    assert!(
        checked >= 10 * 8,
        "only {checked} glossary terms were checked"
    );
}

#[test]
fn never_translated_names_stay() {
    for lang in Lang::ALL {
        for (key, value) in strings(lang) {
            for name in [
                "EternalMonitor",
                "iPad",
                "Windows",
                "Apple Devices",
                "Wi-Fi",
                "USB",
            ] {
                if key.contains(name) {
                    assert!(
                        value.contains(name),
                        "{}: {key:?} must keep {name:?}, reads {value:?}",
                        lang.code()
                    );
                }
            }
        }
    }
}

/// Arabic uses Western digits: Arabic-Indic digits are Arabic script, which
/// the shaper would reverse.
#[test]
fn arabic_has_no_arabic_indic_digits() {
    for (key, value) in strings(Lang::Ar) {
        assert!(
            !value
                .chars()
                .any(|c| ('\u{0660}'..='\u{0669}').contains(&c)),
            "{key:?}"
        );
    }
}

#[test]
fn system_languages_map_to_the_eleven() {
    for (tag, lang) in [
        ("en-US", Lang::En),
        ("es-MX", Lang::Es),
        ("es-ES", Lang::Es),
        ("pt-PT", Lang::PtBr),
        ("pt-BR", Lang::PtBr),
        ("zh-CN", Lang::ZhHans),
        ("zh-SG", Lang::ZhHans),
        ("zh-Hans-HK", Lang::ZhHans),
        ("zh-TW", Lang::En),
        ("zh-HK", Lang::En),
        ("zh-Hant-TW", Lang::En),
        ("ar-SA", Lang::Ar),
        ("hi-IN", Lang::Hi),
        ("ru-RU", Lang::Ru),
        ("ja-JP", Lang::Ja),
        ("fr-CA", Lang::Fr),
        ("de-CH", Lang::De),
        ("ko-KR", Lang::Ko),
        ("nl-NL", Lang::En),
        ("", Lang::En),
    ] {
        assert_eq!(from_system_tag(tag), lang, "{tag}");
    }
}

#[test]
fn a_choice_in_the_app_wins_over_the_installer_and_the_system() {
    assert_eq!(resolve(Some("de")), Lang::De);
    assert_eq!(resolve(Some("zh-Hans")), Lang::ZhHans);
    // Unknown codes and System language fall back like no choice; the test
    // binary has no installer file and macOS reports no system language.
    if cfg!(not(windows)) {
        assert_eq!(resolve(Some(SYSTEM)), Lang::En);
        assert_eq!(resolve(Some("xx")), Lang::En);
        assert_eq!(resolve(None), Lang::En);
    }
}

fn ids(shown: &str) -> Option<(String, String)> {
    automation(shown).map(|names| (names.id, names.name))
}

#[test]
fn translations_switch_and_keep_their_english_ids() {
    activate(Lang::De);
    assert_eq!(tr("Settings"), "Einstellungen");
    assert_eq!(
        ids("Einstellungen"),
        Some(("Settings".into(), "Einstellungen".into()))
    );
    assert_eq!(tr("No such key"), "No such key");
    assert_eq!(ids("No such key"), None);
    let streaming = trf("Streaming to {device}", &[("device", "iPad Pro")]);
    assert_eq!(
        streaming,
        strings(Lang::De)["Streaming to {device}"].replace("{device}", "iPad Pro")
    );
    assert_eq!(
        ids(&streaming),
        Some(("Streaming to iPad Pro".into(), streaming.clone()))
    );
    // A status line is read part by part.
    let mirroring = tr("Mirroring");
    assert_eq!(
        ids(&format!("USB  ·  {mirroring}  ·  60 fps")),
        Some((
            "USB  ·  Mirroring  ·  60 fps".into(),
            format!("USB  ·  {mirroring}  ·  60 fps")
        ))
    );
    activate(Lang::En);
    assert_eq!(tr("Settings"), "Settings");
    // English names itself: the id is the name there.
    assert_eq!(
        ids("Settings"),
        Some(("Settings".into(), "Settings".into()))
    );
    assert_eq!(ids("Einstellungen"), None);
}

#[test]
fn arabic_translations_are_drawn_in_visual_order_and_read_as_written() {
    activate(Lang::Ar);
    let settings = tr("Settings");
    assert_eq!(
        settings,
        strings(Lang::Ar)["Settings"],
        "one word stays as is"
    );
    assert_eq!(ids(settings), Some(("Settings".into(), settings.into())));
    assert!(logical(settings).is_some());
    // A sentence is drawn reordered and read in its own order.
    let written = &strings(Lang::Ar)["This PC isn't on a network"];
    let shown = tr("This PC isn't on a network");
    assert_ne!(shown, written);
    assert_eq!(
        ids(shown),
        Some(("This PC isn't on a network".into(), written.clone()))
    );
    let streaming = trf("Streaming to {device}", &[("device", "Test iPad Pro")]);
    let read = strings(Lang::Ar)["Streaming to {device}"].replace(
        "{device}",
        &format!("{}Test iPad Pro{}", bidi::FSI, bidi::PDI),
    );
    assert_eq!(
        ids(&streaming),
        Some(("Streaming to Test iPad Pro".into(), read))
    );
    activate(Lang::En);
    assert_eq!(logical("Settings"), None);
}

// ── Visual order ────────────────────────────────────────────────────────────
// The expected strings are in display order, left to right. Each Arabic word
// keeps its reading order, since the shaper reverses it when it draws.

#[test]
fn arabic_words_swap_places_and_keep_their_letters() {
    // "تشغيل صوت الكمبيوتر": play, sound, the computer.
    assert_eq!(visual("تشغيل صوت الكمبيوتر"), "الكمبيوتر صوت تشغيل");
}

#[test]
fn a_latin_word_inside_arabic_keeps_its_place() {
    // "افتح EternalMonitor على iPad": open, EternalMonitor, on, iPad.
    assert_eq!(
        visual("افتح EternalMonitor على iPad"),
        "iPad على EternalMonitor افتح"
    );
}

#[test]
fn a_number_with_its_unit_reads_in_order() {
    // "الخطوة 2 من 5": step 2 of 5.
    assert_eq!(visual("الخطوة 2 من 5"), "5 من 2 الخطوة");
    // An isolated value, as `trf` makes it, stays whole: "60 fps".
    let line = format!("البث {}60 fps{}", bidi::FSI, bidi::PDI);
    assert_eq!(visual(&line), "60 fps البث");
}

#[test]
fn several_latin_words_stay_together_and_punctuation_follows_the_arabic() {
    // "البث إلى Test iPad Pro.": streaming to Test iPad Pro, full stop.
    assert_eq!(visual("البث إلى Test iPad Pro."), ".Test iPad Pro إلى البث");
    // Brackets are mirrored inside right-to-left text.
    assert_eq!(visual("شاشة (ثانية)"), "(ثانية) شاشة");
}

#[test]
fn latin_text_is_left_alone() {
    assert_eq!(visual("Settings"), "Settings");
    assert_eq!(visual("Test iPad Pro"), "Test iPad Pro");
}

#[test]
fn wrapped_arabic_breaks_in_reading_order() {
    // One "character" per letter as the width: three words of three letters
    // and a space fit two words to a line.
    let text = "ابت ثجح خدذ";
    let lines = bidi::wrap(text, 7.0, |line| line.chars().count() as f32);
    assert_eq!(lines, "ثجح ابت\nخدذ");
}

#[test]
fn cut_arabic_loses_the_end_of_its_sentence() {
    let width = |line: &str| line.chars().count() as f32;
    // "البث إلى" (streaming to) and a long iPad name, isolated as `trf`
    // makes it: the name loses its end, and the "…" ends the name.
    let line = format!("البث إلى {}Test iPad Pro Max{}", bidi::FSI, bidi::PDI);
    assert_eq!(bidi::truncate(&line, 19.0, width), "Test iPad… إلى البث");
    // Arabic words go from the end of the sentence: the drawn left.
    assert_eq!(bidi::truncate("ابت ثجح خدذ", 8.0, width), "…ثجح ابت");
    // What fits stays whole.
    assert_eq!(bidi::truncate("ابت ثجح", 8.0, width), "ثجح ابت");
}
