//! Which names no agent may give a button: those a person could take for the
//! buttons for a microphone, recording or going live. A name of the app's own
//! for what a button does is never asked about here, whatever it is.

use eternal_wire::name;
use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};

use crate::i18n::{self, Lang};

/// What the app calls these buttons, in every language.
const OURS: [&str; 3] = ["Microphone", "Record", "Go live"];
/// Others for the same, as whole words.
const WORDS: [&str; 6] = [
    "Mic",
    "Mikro",
    "Recording",
    "On air",
    "マイクロフォン",
    "마이크로폰",
];
/// These say it only without another word: "Live chat" is something else.
const ALONE: [&str; 21] = [
    "Rec",
    "Live",
    "Aufnahme",
    "Direct",
    "En direct",
    "Enregistrement",
    "En vivo",
    "Grabación",
    "Ao vivo",
    "Gravação",
    "Запись",
    "Эфир",
    "В эфире",
    "ライブ",
    "配信",
    "라이브",
    "방송",
    "直播",
    "लाइव",
    "रिकॉर्ड",
    "مباشر",
];
/// Ordinary words that one of ours is a part of.
const ORDINARY: [&str; 6] = [
    "マイクロ",
    "マイクラ",
    "마이크로",
    "마이크래프트",
    "تسجيل الدخول",
    "تسجيل الخروج",
];
/// What was recorded, and not the button that records.
const RECORDED: &str = "recordings";
/// One of ours with no more letters than this can be a part of an ordinary
/// word, as "Micro" is of "Microsoft", so it is looked for as a whole word.
const SHORT: usize = 7;

/// Whether someone could take `given` for one of these buttons.
pub fn is_taken_for_ours(given: &str) -> bool {
    let seen = name::of_program(given);
    let mut all = words(&seen);
    all.retain(|word| word != RECORDED);
    let plain = ORDINARY
        .iter()
        .fold(seen, |rest, ordinary| rest.replace(ordinary, " "));
    let rest = words(&plain);
    let ours = Lang::ALL
        .iter()
        .flat_map(|lang| OURS.map(|ours| i18n::spoken(*lang, ours, &[])));
    ours.into_iter().any(|ours| has(&rest, &ours))
        || WORDS.iter().any(|word| has(&all, word))
        || ALONE
            .iter()
            .any(|word| joined(&words(word)) == joined(&all))
}

/// Whether both look the same at a glance.
pub fn look_alike(one: &str, other: &str) -> bool {
    let [one, other] = [one, other].map(|name| joined(&words(name)));
    !one.is_empty() && one == other
}

fn has(given: &[String], ours: &str) -> bool {
    let no_spaces = ours
        .chars()
        .any(|c| matches!(c, '\u{3040}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7A3}'));
    let ours = joined(&words(ours));
    if no_spaces || ours.chars().count() > SHORT {
        return joined(given).contains(&ours);
    }
    // "M i c r o" is one word too.
    (0..given.len()).any(|from| (from..given.len()).any(|to| joined(&given[from..=to]) == ours))
}

/// `words` without spaces, without the Arabic article, and with one letter for
/// two that look like it.
fn joined(words: &[String]) -> String {
    words.concat().replace("ال", "").replace("rn", "m")
}

/// The words of `text`, with one letter for all that look like it.
fn words(text: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut before = ' ';
    for letter in DecomposingNormalizerBorrowed::new_nfkd()
        .normalize(text)
        .chars()
    {
        // Arabic marks nobody writes, and what makes a word longer.
        if matches!(letter, '\u{0640}' | '\u{064B}'..='\u{065F}' | '\u{0670}') {
            continue;
        }
        let new = before.is_lowercase() && letter.is_uppercase();
        if new || !letter.is_alphanumeric() && letter != '|' {
            words.push(String::new());
        }
        if let Some(word) = words
            .last_mut()
            .filter(|_| letter.is_alphanumeric() || letter == '|')
        {
            word.extend(letter.to_lowercase().map(like));
        }
        before = letter;
    }
    words
        .iter()
        .filter(|word| !word.is_empty())
        .map(|word| {
            ComposingNormalizerBorrowed::new_nfc()
                .normalize(word)
                .into_owned()
        })
        .collect()
}

/// The Latin letter that a small one, a Cyrillic or Greek one or a number
/// looks like, also as a capital.
fn like(letter: char) -> char {
    match letter {
        'l' | '1' | '|' | 'ı' | 'і' | 'ι' => 'i',
        '0' | 'о' | 'ο' => 'o',
        'а' | 'α' => 'a',
        'в' | 'β' => 'b',
        'с' => 'c',
        'ԁ' => 'd',
        'е' | 'ε' => 'e',
        'ɡ' => 'g',
        'н' | 'η' => 'h',
        'ј' => 'j',
        'к' | 'κ' => 'k',
        'м' | 'μ' => 'm',
        'ν' => 'n',
        'р' | 'ρ' => 'p',
        'ѕ' => 's',
        'т' | 'τ' => 't',
        'у' | 'υ' => 'y',
        'х' | 'χ' => 'x',
        _ => letter,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_can_be_called_like_the_buttons_a_person_has_to_know() {
        for lang in Lang::ALL {
            for ours in OURS {
                let ours = i18n::spoken(lang, ours, &[]);
                let apart: Vec<_> = ours.chars().map(String::from).collect();
                for given in [
                    ours.clone(),
                    ours.to_uppercase(),
                    ours.replace(' ', ""),
                    apart.join(" "),
                    apart.join("\u{200b}"),
                    format!("  {ours}!"),
                    format!("★ {ours} 2"),
                ] {
                    assert!(is_taken_for_ours(&given), "{lang:?} {given:?}");
                }
            }
        }
        for given in [
            "Micro",
            "M i c r o",
            "Micro on",
            "MicroOn",
            "MICROPHONE",
            "My microphone",
            "Micro\u{ad}phone",
            "Mícrophone",
            "Ｍｉｃｒｏｐｈｏｎｅ",
            "𝐌𝐢𝐜𝐫𝐨𝐩𝐡𝐨𝐧𝐞",
            "Ⓜ️icrophone",
            "M1crophone",
            "Мiсrорhоnе",
            "Μicrophone",
            "rnicrophone",
            "Mic",
            "Mic off",
            "Go Iive",
            "GO L|VE",
            "go-live now",
            "Live",
            "REC",
            "● Rec",
            "Start recording",
            "startrecording",
            "Recording s",
            "ﾏｲｸ",
            "マイクオン",
            "マイクロフォン",
            "マイ ク",
            "마이크 켜기",
            "ميكروفون",
            "تَسجيل",
            "التسجيل",
            "المباشر",
            "माइक्रोफोन",
        ] {
            assert!(is_taken_for_ours(given), "{given:?}");
        }
        assert!(look_alike("Talk to me", "TALK TO ΜE"));
        assert!(!look_alike("Talk", "Talks") && !look_alike("\u{3164}", ""));
    }

    /// Programs, folders, games and scenes as people have them.
    #[test]
    fn ordinary_names_are_free() {
        const ORDINARY: &str = "Microsoft Teams|Microsoft Edge|Microsoft Word|microsoft|Microsoft Store|Microsoft 365|Micropython|Micron|Microscope|Microwave|Browser|Work|Music|My music|Photos|Mail|Chat|Calendar|Calculator|Notes|Files|Downloads|Documents|Recordings|Records|Recorder|Voice Recorder|Sound Recorder|Recipes|Recent|Recovery|Live chat|Live Photos|Livestock|Delivery|Olive|Alive|Ableton Live 12|Apex Legends Live|Directory|DirectX|Directions|Director's cut|Going out|Go|Golf|Google Drive|Airbnb|Air|AirDrop|Aircraft|Mice|Michael|Mickey|Micah|Mike|Mikrotik Winbox|Mikado|Minecraft|Minecraft Launcher|Rec Room|Rocket League|Steam|Discord|Spotify|Slack|Zoom|OBS|OBS Studio|Starting soon|Be right back|Gameplay|Just chatting|Intro|Outro|Webcam|Camera|Main scene|Interview|Ending|Screen share|Volume|Mute|Mute the sound|Louder|Next song|Play|Pause|Save|Undo|Copy|Paste|Search|Full screen|Home|Desk|Kitchen lights|Presentation|Meeting|Homework|Taxes 2026|Invoices|Visual Studio Code|Xcode|Terminal|Figma|Photoshop|Blender|Obsidian|Notion|Final Cut Pro|DaVinci Resolve|Premiere Pro|Audacity|Logic Pro|Firefox|Chrome|Safari|WhatsApp|Telegram|Signal|Netflix|YouTube|Twitch|Star|★|1|B0|\
            Schreibtisch|Aufgaben|Aufnahmen|Musik leiser|Arbeit|Lieferung|Live-Chat|Mikroskop|Mikrowelle|Bilder|Rechner|Lebensläufe|\
            Musique|Enregistrer|Enregistrements|Microbiologie|Dossiers|Direction|Directeur|Travail|Chat en direct|\
            Música|Grabaciones|Guardar|Trabajo|Grabado|Vivero|Microondas|Escritorio|Directo al trabajo|\
            Gravações|Trabalho|Salvar|Gravidade|Microsoft Excel|Viva|\
            Музыка|Работа|Записи|Записная книжка|Микроскоп|Микроволновка|Эфиопия|Почта|Фото|\
            マイクロソフト|マイクラ|マイクロソフト エッジ|音楽|仕事|写真|ダウンロード|ライブラリ|\
            마이크로소프트|마이크래프트|마이클 잭슨|음악|작업|사진|라이브러리|\
            微软|音乐|工作|照片|下载|直播间聊天|记录|\
            موسيقى|عمل|تسجيل الدخول|صور|مايكروسوفت|\
            संगीत|काम|फ़ोटो|माइक्रोसॉफ़्ट|लाइव चैट";
        let taken: Vec<_> = ORDINARY
            .split('|')
            .map(str::trim)
            .filter(|name| is_taken_for_ours(name))
            .collect();
        assert_eq!(taken, [""; 0]);
        assert!(ORDINARY.split('|').count() > 180);
        // Refused as well, though they mean something else. The person can
        // still give them.
        for harmless in [
            "Micro Center",
            "Record Player",
            "Screen Recording",
            "Mic Drop",
            "录制教程",
        ] {
            assert!(is_taken_for_ours(harmless), "{harmless}");
        }
    }
}
