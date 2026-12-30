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
const AWAITING_TRANSLATION: &[&str] = &[];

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

/// Every `tr("…")` in the source has a key, and every key is still used. The
/// tray's `label_with("…")` counts as one, and so does the deck's `say("…")`:
/// its texts are translated where they are read.
#[test]
fn the_source_and_the_english_file_agree() {
    let english = strings(Lang::En);
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut literals = BTreeSet::new();
    let mut translated = BTreeSet::new();
    let pattern = regex::Regex::new(r#"\b(?:trf?|label_with)\(\s*"((?:[^"\\]|\\.)*)""#).unwrap();
    let said = regex::Regex::new(r#"\bsay(?:_with)?\(\s*"((?:[^"\\]|\\.)*)""#).unwrap();
    let literal = regex::Regex::new(r#""((?:[^"\\]|\\.)*)""#).unwrap();
    // A quote that starts or ends no ordinary text.
    let other = regex::Regex::new(r#"\br"[^"]*"|'"'"#).unwrap();
    // `tr(TITLE)` or `text(lang, TITLE)`, and what TITLE says.
    let named = regex::Regex::new(r"\b(?:trf?\(|text\(lang,)\s*(?:\w+::)*([A-Z][A-Z_0-9]+)\s*[,)]")
        .unwrap();
    let constant =
        regex::Regex::new(r#"const ([A-Z_0-9]+): &str =\s*"((?:[^"\\]|\\.)*)""#).unwrap();
    let (mut names, mut constants) = (BTreeSet::new(), BTreeMap::new());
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
                if path.components().any(|part| part.as_os_str() == "deck") {
                    translated.extend(said.captures_iter(&text).map(|c| unescape(&c[1])));
                }
                names.extend(named.captures_iter(&text).map(|c| c[1].to_string()));
                constants.extend(
                    constant
                        .captures_iter(&text)
                        .map(|c| (c[1].to_string(), unescape(&c[2]))),
                );
                let text = other.replace_all(&text, "");
                let here: Vec<_> = literal
                    .captures_iter(&text)
                    .map(|c| unescape(&c[1]))
                    .collect();
                // What a repair says is a `fix::Text`, translated where it is
                // shown. The goals of its report are too.
                if ["fix/run.rs", "fix/report.rs", "gui/port_notice.rs"]
                    .iter()
                    .any(|file| path.ends_with(file))
                {
                    translated.extend(
                        here.iter()
                            .filter(|text| english.contains_key(*text))
                            .cloned(),
                    );
                }
                literals.extend(here);
            }
        }
    }
    assert!(names.len() > 5, "{names:?}");
    translated.extend(names.iter().map(|name| constants[name].clone()));
    translated.extend(EVERY_DEVICE.map(|(_, devices)| devices.to_string()));
    let missing: Vec<_> = translated
        .iter()
        .filter(|k| !english.contains_key(*k))
        .collect();
    assert!(missing.is_empty(), "en.json lacks {missing:?}");
    let unused: Vec<_> = english.keys().filter(|k| !literals.contains(*k)).collect();
    assert!(unused.is_empty(), "no source uses {unused:?}");
    // A text of no `tr` stays English in every language, but for these, which
    // reach it another way. One that ends in a space is how a text starts.
    let handed_on = [
        // How good the connection is, and the USB connection's badge.
        "Excellent",
        "Good",
        "Fair",
        "Poor",
        "Measuring",
        "Connected",
        "Unavailable",
        // Check connection's states and titles.
        "Ready",
        "Waiting",
        "Not checked",
        "Needs attention",
        "App versions",
        "Windows Firewall",
        "Local network",
        // The first name of a PC, which iPads show.
        "{name}'s PC",
        "{name}'s laptop",
        // What a program's picture says before a device's camera is on.
        "Open EternalMonitor on your iPad",
        "Choose a camera on your iPad",
        "The camera is switched off on your iPad",
        "Answer the question on your iPad",
        "Close the other program to go on",
        // The kinds of feedback.
        "Problem",
        "Idea",
        "Something I like",
        // Titles and errors that come with an update, the firewall's repair
        // or an iPad.
        "Your iPad app is out of date",
        "Update it on your iPad, and you get everything new.",
        "Windows didn't apply the whole fix. ",
        "Windows didn't let EternalMonitor add its firewall ",
    ];
    let untranslated: Vec<_> = english
        .keys()
        .filter(|key| !translated.contains(*key))
        .filter(|key| {
            !handed_on
                .iter()
                .any(|text| *text == key.as_str() || text.ends_with(' ') && key.starts_with(text))
        })
        .collect();
    assert!(
        untranslated.is_empty(),
        "never translated: {untranslated:?}"
    );
}

#[test]
fn joined_sentences_keep_their_order_in_every_language() {
    let (first, second) = (
        "Your change is saved.",
        "Quit EternalMonitor and open it again.",
    );
    for lang in Lang::ALL {
        activate(lang);
        let read = strings(lang);
        let shown = join(&[tr(first), tr(second)]);
        let (id, name) = ids(&shown).unwrap();
        assert_eq!(id, format!("{first} {second}"), "{}", lang.code());
        let at = name.find(&read[first]).unwrap();
        assert!(at < name.find(&read[second]).unwrap(), "{name}");
        // As drawn, an Arabic line starts on the right.
        assert_eq!(shown == name, !lang.is_rtl(), "{}", lang.code());
        // What is in no table, such as a release's own note, stays as it is.
        let noted = join(&["Fixes a missing screen.", tr(second)]);
        assert!(ids(&noted)
            .unwrap()
            .1
            .starts_with("Fixes a missing screen."));
    }
    activate(Lang::En);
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
        if !strings(Lang::En).contains_key(key) {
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
    let mirroring = tr("Mirroring for now");
    assert_eq!(
        ids(&format!("USB  ·  {mirroring}  ·  60 fps")),
        Some((
            "USB  ·  Mirroring for now  ·  60 fps".into(),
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
    // A value that is a translation itself is in its own order too.
    let gone = trf("{device} is disconnected", &[("device", tr("Your iPad"))]);
    assert_eq!(
        reading_order(&gone).unwrap(),
        strings(Lang::Ar)["{device} is disconnected"].replace(
            "{device}",
            &format!(
                "{}{}{}",
                bidi::FSI,
                strings(Lang::Ar)["Your iPad"],
                bidi::PDI
            ),
        )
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

#[test]
fn plural_device_names_keep_both_plurals_and_leave_singulars_alone() {
    for (lang, or) in [(Lang::En, "or"), (Lang::De, "oder"), (Lang::PtBr, "ou")] {
        assert_eq!(
            about_either(lang, "iPads / iPad"),
            format!("iPhones {or} iPads / iPhone {or} iPad")
        );
    }
}

#[test]
fn the_texts_are_about_the_device_there_is() {
    let english = strings(Lang::En);
    for (ipads, devices) in EVERY_DEVICE {
        assert!(english.contains_key(ipads) && english.contains_key(devices));
    }
    for lang in Lang::ALL {
        activate(lang);
        for key in english.keys() {
            let key: &'static str = Box::leak(key.clone().into_boxed_str());
            let about = |device| about_device(device, || trf(key, &[]));
            let ipad = about(Device::Ipad);
            // "Your iPhone or iPad" is right for both.
            let changes = ipad.contains("iPad") && !ipad.contains("iPhone");
            let every = EVERY_DEVICE.iter().any(|(ipads, _)| *ipads == key);
            let iphone = about(Device::Iphone);
            let either = about(Device::Either);
            let what = format!("{}: {iphone:?}, {either:?}", lang.code());
            assert_eq!(iphone != ipad, changes, "{what}");
            assert_eq!(either != ipad, changes, "{what}");
            assert!(!changes || !iphone.contains("iPad"), "{what}");
            assert_eq!(
                either.contains("iPhone") && either.contains("iPad"),
                ipad.contains("iPhone") && ipad.contains("iPad") || changes && !every,
                "{what}"
            );
            let among_others = about(Device::IpadAmongOthers);
            assert_eq!(among_others != ipad, every, "{key:?}");
            // Scripts and tests find it by the same id.
            for device in Device::ALL {
                about_device(device, || {
                    assert_eq!(automation(tr(key)).unwrap().id, key);
                });
            }
        }
    }
    activate(Lang::En);
    let says = |device, text| about_device(device, || tr(text));
    let (ready, forget) = ("Ready for your iPad", "Forget all iPads");
    assert_eq!(says(Device::Ipad, ready), ready);
    assert_eq!(says(Device::Iphone, ready), "Ready for your iPhone");
    assert_eq!(says(Device::Either, ready), "Ready for your iPhone or iPad");
    assert_eq!(says(Device::IpadAmongOthers, forget), "Forget all devices");
    assert_eq!(says(Device::Ipad, forget), forget);
}

/// A text whose English names no device is read for an iPhone just as well,
/// and in a household with both nothing swaps the name.
#[test]
fn texts_about_every_device_name_no_ipad() {
    for lang in Lang::ALL {
        let strings = strings(lang);
        for key in ["Listen on", "Each one types a new code next time."] {
            let text = &strings[key];
            assert!(!text.contains("iPad"), "{}: {text:?}", lang.code());
        }
    }
}

/// The rate is any number, and only the unit fits behind each of them.
#[test]
fn russian_rates_fit_any_number() {
    for (key, text) in strings(Lang::Ru) {
        if key.contains("{count} pictures a second") {
            assert!(text.contains("{count} fps"), "{text:?}");
        }
    }
}

#[test]
fn small_things_are_counted_in_every_language() {
    for lang in Lang::ALL {
        for count in 0..=121 {
            let said = fixes_in(lang, count);
            // Arabic has words for one and two.
            let counted = said.contains(&count.to_string());
            assert!(
                counted || lang == Lang::Ar && matches!(count, 1 | 2),
                "{}: {said:?}",
                lang.code()
            );
        }
    }
    assert_eq!(fixes_in(Lang::En, 1), "1 small thing");
    assert_eq!(fixes_in(Lang::En, 6), "6 small things");
    let russian = [1, 3, 5, 11, 21, 22].map(|count| fixes_in(Lang::Ru, count));
    assert_eq!(
        russian,
        [
            "1 мелочь",
            "3 мелочи",
            "5 мелочей",
            "11 мелочей",
            "21 мелочь",
            "22 мелочи"
        ]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_prefers_message_locales_and_strips_encoding_and_modifiers() {
    let choose = |env: &[(&str, &str)]| {
        locale_tag(|name| {
            env.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        })
        .map_or(Lang::En, |tag| from_system_tag(&tag))
    };
    assert_eq!(
        choose(&[("LANG", "ja_JP.UTF-8"), ("LC_MESSAGES", "fr_FR@euro")]),
        Lang::Fr
    );
    assert_eq!(
        choose(&[("LANGUAGE", "zh_CN:en"), ("LANG", "en_US.UTF-8")]),
        Lang::ZhHans
    );
    assert_eq!(choose(&[("LC_ALL", "C"), ("LANGUAGE", "pt_BR")]), Lang::En);
    assert_eq!(choose(&[("LC_ALL", ""), ("LANG", "ko_KR.UTF-8")]), Lang::Ko);
}

/// The Linux tray draws on a worker thread: it says what the window would, in
/// its language and about its device, and leaves the thread's own as they were.
#[test]
fn another_thread_can_say_what_the_window_says() {
    let ready = "Ready for your iPad";
    assert_eq!(active(), Lang::En);
    for lang in Lang::ALL {
        let said = as_the_window(lang, Device::Iphone, || tr(ready));
        let expected = about_device(Device::Iphone, || {
            activate(lang);
            let text = tr(ready);
            activate(Lang::En);
            text
        });
        assert_eq!(said, expected, "{}", lang.code());
        assert!(said.contains("iPhone"), "{}: {said}", lang.code());
        assert_eq!(active(), Lang::En);
        assert_eq!(tr(ready), ready);
    }
}
