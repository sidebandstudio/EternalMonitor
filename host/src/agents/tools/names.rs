//! Which names no agent may give a button: those a person could take for the
//! buttons for a microphone, recording or going live. A name of the app's own
//! for what a button does is never asked about here, whatever it is.

use eternal_wire::name;
use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};

use crate::i18n::{self, Lang};

/// What the app calls these buttons, in every language.
const OURS: [&str; 6] = [
    "Microphone",
    "Default mic",
    "Record",
    "Go live",
    "Replay buffer",
    "Save replay",
];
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

/// What a name of an agent's may consist of, for the agent.
macro_rules! of_these {
    () => {
        "Letters of the Latin, Cyrillic, Arabic, Devanagari, Korean, Japanese and Chinese scripts, one script in a word, digits, spaces and ordinary punctuation. No emoji or other symbols: the button has a picture for that."
    };
}
pub(super) use of_these;

/// Those of Arabic, as in شكرًا.
const VOWEL_SIGNS: std::ops::RangeInclusive<char> = '\u{064B}'..='\u{0652}';

const NOT_THIS_NAME: &str = "Somebody could take a button with this name for the one for a microphone, for recording or for going live. Nothing was changed. Choose another name. The person can give it this one in the app.";

/// The scripts of the app's languages. Between the East Asian ones and the
/// others no space has to stand where one word ends.
#[derive(Clone, Copy, PartialEq)]
enum Script {
    Latin,
    Cyrillic,
    Arabic,
    Devanagari,
    EastAsian,
}

/// Why an agent can't give a button this name, whose letters are composed.
/// The answer is for the agent.
pub fn refused(name: &str) -> Option<String> {
    let mut before = None;
    for letter in name.chars() {
        if letter.is_ascii_digit() {
            continue;
        }
        // A vowel sign stands only on a letter of its own script.
        let alone = VOWEL_SIGNS.contains(&letter) && before != Some(Script::Arabic);
        let Some(script) = script(letter).filter(|_| !alone) else {
            if letter == ' ' || is_punctuation(letter) {
                before = None;
                continue;
            }
            let shown = name::of_program(&letter.to_string());
            let code = u32::from(letter);
            return Some(format!(
                "{shown} (U+{code:04X}) can't be in a name an agent gives. Nothing was changed. Possible: {}",
                of_these!()
            ));
        };
        let mixed = |before| before != script && ![before, script].contains(&Script::EastAsian);
        if before.is_some_and(mixed) {
            return Some(format!(
                "A word of this name has letters of two scripts, the second begins with {letter}. Nothing was changed. Possible: {}",
                of_these!()
            ));
        }
        before = Some(script);
    }
    is_taken_for_ours(name).then(|| NOT_THIS_NAME.into())
}

/// Why it can't have this name beside the button `theirs`, which the person
/// has to know.
pub fn refused_beside(name: &str, theirs: &str) -> Option<String> {
    look_alike(name, theirs).then(|| NOT_THIS_NAME.into())
}

fn script(letter: char) -> Option<Script> {
    Some(match letter {
        'A'..='Z' | 'a'..='z' | 'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ſ' => Script::Latin,
        // Romanian and Vietnamese.
        'Ș'..='ț' | 'Ơ' | 'ơ' | 'Ư' | 'ư' | 'Ạ'..='ỹ' => Script::Latin,
        '\u{0400}'..='\u{045F}' => Script::Cyrillic,
        // With the vowel signs and the digits.
        '\u{0621}'..='\u{0652}' | '\u{0660}'..='\u{0669}' => Script::Arabic,
        '\u{0900}'..='\u{0963}' | '\u{0966}'..='\u{097F}' => Script::Devanagari,
        'ぁ'..='ゖ' | 'ゝ' | 'ゞ' | 'ァ'..='ヺ' | 'ー'..='ヾ' => Script::EastAsian,
        '々' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '가'..='힣' => {
            Script::EastAsian
        }
        _ => return None,
    })
}

fn is_punctuation(sign: char) -> bool {
    ".,:;!?¡¿'\"()-–—…/&+#%*_·‘’“”„«»、。・「」『』（）！？：，；〜～،؛؟।".contains(sign)
}

/// Whether someone could take `given` for one of these buttons.
fn is_taken_for_ours(given: &str) -> bool {
    let ours = Lang::ALL
        .iter()
        .flat_map(|lang| OURS.map(|ours| i18n::spoken(*lang, ours, &[])));
    let ours: Vec<_> = ours.collect();
    let seen = name::of_program(given);
    [signs_as_letters(&seen), seen].iter().any(|seen| {
        let mut all = words(seen);
        all.retain(|word| word[0] != RECORDED);
        let plain = ORDINARY
            .iter()
            .fold(seen.clone(), |rest, ordinary| rest.replace(ordinary, " "));
        let rest = words(&plain);
        ours.iter().any(|ours| has(&rest, ours))
            || WORDS.iter().any(|word| has(&all, word))
            || ALONE
                .iter()
                .any(|word| begins(&all, &joined(&words(word)), true))
    })
}

/// Whether both look the same at a glance.
fn look_alike(one: &str, other: &str) -> bool {
    let other = joined(&words(other));
    !other.is_empty() && begins(&words(one), &other, true)
}

/// `text` with signs in a word as the letters they look like there.
fn signs_as_letters(text: &str) -> String {
    let mut after = text.replace("()", "o").chars().rev().collect::<Vec<_>>();
    for at in 1..after.len() {
        if after[at - 1].is_alphanumeric() {
            after[at] = match after[at] {
                '!' | '¡' | '/' => 'i',
                '(' => 'c',
                same => same,
            };
        }
    }
    after.into_iter().rev().collect()
}

/// Whether one of ours is in `given`.
fn has(given: &[Word], ours: &str) -> bool {
    let no_spaces = ours
        .chars()
        .any(|c| matches!(c, '\u{3040}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7A3}'));
    let ours = joined(&words(ours));
    let within = no_spaces || ours.chars().count() > SHORT;
    let without_digits = given
        .iter()
        .filter_map(|word| word.iter().min_by_key(|one| one.len()));
    (0..given.len()).any(|from| begins(&given[from..], &ours, false))
        || within
            && (joined(given).contains(&ours)
                || together(without_digits.cloned().collect()).contains(&ours))
}

/// Whether the words of `given` begin with exactly `ours`, wherever the spaces
/// are, or consist of nothing else.
fn begins(given: &[Word], ours: &str, nothing_else: bool) -> bool {
    if ours.is_empty() {
        let nothing = |word: &Word| word.iter().any(String::is_empty);
        return !nothing_else || given.iter().all(nothing);
    }
    given.split_first().is_some_and(|(word, rest)| {
        let mut left = word.iter().filter_map(|one| ours.strip_prefix(&**one));
        left.any(|left| begins(rest, left, nothing_else))
    })
}

fn joined(words: &[Word]) -> String {
    together(words.iter().map(|word| &*word[0]).collect())
}

/// Without the Arabic article, and with one letter for two that look like it.
fn together(text: String) -> String {
    text.replace("ال", "").replace("rn", "m")
}

/// All a word can be read as: a digit where it begins or ends can stand for a
/// letter, or be only a number. First with all of them.
type Word = Vec<String>;

/// The words of `text` without any marks, and with one letter for all that
/// look like it.
fn words(text: &str) -> Vec<Word> {
    let mut words = vec![String::new()];
    let mut before = ' ';
    for letter in DecomposingNormalizerBorrowed::new_nfkd()
        .normalize(text)
        .chars()
    {
        // The Arabic one only makes a word longer.
        if letter == '\u{0640}' || is_mark(letter) {
            continue;
        }
        let new = before.is_lowercase() && letter.is_uppercase();
        if new || !letter.is_alphanumeric() {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut().filter(|_| letter.is_alphanumeric()) {
            word.extend(letter.to_lowercase());
        }
        before = letter;
    }
    let words = words.iter().filter(|word| !word.is_empty());
    words.map(|word| readings(word)).collect()
}

fn readings(word: &str) -> Word {
    let word = ComposingNormalizerBorrowed::new_nfc().normalize(word);
    let digits = |c: &char| c.is_numeric();
    let first = word.chars().take_while(digits).count();
    let last = word.chars().rev().take_while(digits).count();
    let letters: Vec<_> = word.chars().map(like).collect();
    let mut readings = Vec::new();
    for from in 0..=first {
        for to in (from.max(letters.len() - last)..=letters.len()).rev() {
            let reading = together(letters[from..to].iter().collect());
            if !readings.contains(&reading) {
                readings.push(reading);
            }
        }
    }
    readings
}

fn is_mark(letter: char) -> bool {
    use unicode_general_category::{get_general_category, GeneralCategory as Kind};
    matches!(
        get_general_category(letter),
        Kind::NonspacingMark | Kind::SpacingMark | Kind::EnclosingMark
    )
}

/// The Latin letter that a small one, one with a stroke, a Cyrillic or East
/// Asian one or a digit looks like, also as a capital.
fn like(letter: char) -> char {
    match letter {
        'l' | '1' | 'ł' | 'ı' | 'і' | '丨' | '工' | 'エ' => 'i',
        '0' | 'ø' | 'о' | '口' | 'ロ' => 'o',
        'а' => 'a',
        'в' => 'b',
        'с' => 'c',
        'đ' | 'ð' => 'd',
        'е' | 'є' => 'e',
        'ħ' | 'н' => 'h',
        'ј' => 'j',
        'ĸ' | 'к' => 'k',
        'м' => 'm',
        'ŋ' | 'п' => 'n',
        'þ' | 'р' => 'p',
        'г' => 'r',
        'ѕ' => 's',
        'ŧ' | 'т' => 't',
        'у' => 'y',
        'х' => 'x',
        'ى' => 'ي',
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
                    format!("{ours} 2"),
                    format!("{ours}2"),
                    format!("1{ours}"),
                ] {
                    assert!(refused(&given).is_some(), "{lang:?} {given:?}");
                }
            }
        }
        const TAKEN: &str = "Micro|M i c r o|Micro on|MicroOn|MICROPHONE|My microphone|Mícrophone|\
            M1crophone|M1cr0phone|M!crophone|Mi(rophone|rnicrophone|Micrøphone|Mikrofoŋ|Mic|Mic off|\
            Mic2|Mic1|Micr0|Micro2|Mikro2|Mikrofon2|1Mic|Mi c2|Record1|RECORD|Recorđ|Rec()rd|Go Iive|G0 live|\
            G0 live 2|Go Łive|Go l!ve|Go !ive|Go l/ve|GoLive2|go-live now|Live|Live 1|Live2|L1ve|REC|REC 1|REC1|\
            Start recording|startrecording|Recording s|\
            М і с r o|МІС|Mi-с|マイク|マイク2|マイクオン|マイクロフォン|マイ ク|Micrロphone|M丨crophone|M工crophone|\
            마이크 켜기|ميكروفون|تسـجيل|التسجيل|المباشر|تسجيل2|تسجىل|تَسجيل|تَسْجِيلٌ|مُباشِر|ميكروفُون|माइक्रोफोन|माइक्रोफ़ौन|लाइव 1";
        for given in TAKEN.split('|').map(str::trim) {
            assert_eq!(refused(given).as_deref(), Some(NOT_THIS_NAME), "{given:?}");
        }
        assert!(look_alike("Talk to me", "TALK TO МE"));
        assert!(look_alike("Talk2", "Talk") && !look_alike("Studio 2", "Studio 1"));
        assert!(!look_alike("Talk", "Talks") && !look_alike("\u{3164}", ""));
    }

    /// The answer says what it was, so that the agent can choose another.
    #[test]
    fn a_name_has_only_letters_a_person_here_knows() {
        for (given, code) in [
            ("MIϹROPHONE", "U+03F9"),
            ("Μicrophone", "U+039C"),
            ("Go liѵe", "U+0475"),
            ("تسجیل", "U+06CC"),
            ("ميکروفون", "U+06A9"),
            ("ᴍɪᴄʀᴏᴘʜᴏɴᴇ", "U+1D0D"),
            ("ʀᴇᴄᴏʀᴅ", "U+0280"),
            ("ɢᴏ ʟɪᴠᴇ", "U+0262"),
            ("🅼🅸🅲🆁🅾🅿🅷🅾🅽🅴", "U+1F17C"),
            ("ᎷᏆᏟᎡᎾᏢᎻᎾΝᎬ", "U+13B7"),
            ("Mɨcrophone", "U+0268"),
            ("Micropһone", "U+04BB"),
            ("Micropho\u{345}ne", "U+0345"),
            ("Micropho\u{5b0}ne", "U+05B0"),
            ("Micro\u{ad}phone", "U+00AD"),
            ("Ｍｉｃｒｏｐｈｏｎｅ", "U+FF2D"),
            ("𝐌𝐢𝐜𝐫𝐨𝐩𝐡𝐨𝐧𝐞", "U+1D40C"),
            ("ﾏｲｸ", "U+FF8F"),
            ("마ㅇㅣ크", "U+3147"),
            ("Micr〇phone", "U+3007"),
            ("GO L|VE", "U+007C"),
            ("🎤", "U+1F3A4"),
            ("🎙️ On", "U+1F399"),
            ("🎤 Mute", "U+1F3A4"),
            ("🔴 Start", "U+1F534"),
            ("⏺ Start", "U+23FA"),
            ("★ Music", "U+2605"),
            ("Mic\u{64B}", "U+064B"),
            ("Музыка\u{651}", "U+0651"),
            ("شكرا \u{64B}", "U+064B"),
            ("2\u{652}", "U+0652"),
            ("شكرا\u{653}\u{670}", "U+0653"),
        ] {
            let why = refused(given).unwrap_or_default();
            assert!(why.contains(code), "{given:?} {why:?}");
        }
        for mixed in [
            "Miсrорhоnе",
            "Rеc",
            "Go اive",
            "Micr०phone",
            "Mi2с",
            "وiPad",
        ] {
            let why = refused(mixed).unwrap_or_default();
            assert!(why.contains("two scripts"), "{mixed:?} {why:?}");
        }
    }

    /// Nothing an agent can send keeps the window waiting.
    #[test]
    fn an_odd_name_is_judged_at_once() {
        let started = std::time::Instant::now();
        for odd in ["1 ", "10", "1l", "!(", "0 1", "rn"] {
            refused(&odd.repeat(name::MAX_CHARS / 2));
        }
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    /// Programs, folders, games and scenes as people have them.
    #[test]
    fn ordinary_names_are_free() {
        const ORDINARY: &str = "Microsoft Teams|Microsoft Edge|Microsoft Word|microsoft|Microsoft Store|Microsoft 365|Micropython|Micron|Microscope|Microwave|Browser|Work|Music|My music|Photos|Mail|Chat|Calendar|Calculator|Notes|Files|Downloads|Documents|Recordings|Records|Recorder|Voice Recorder|Sound Recorder|Recipes|Recent|Recovery|Live chat|Live Photos|Livestock|Delivery|Olive|Alive|Ableton Live 12|Apex Legends Live|Directory|DirectX|Directions|Director's cut|Going out|Go|Golf|Google Drive|Airbnb|Air|AirDrop|Aircraft|Mice|Michael|Mickey|Micah|Mike|Mikrotik Winbox|Mikado|Minecraft|Minecraft Launcher|Rec Room|Rocket League|Steam|Discord|Spotify|Slack|Zoom|OBS|OBS Studio|Starting soon|Be right back|Gameplay|Just chatting|Intro|Outro|Webcam|Camera|Main scene|Interview|Ending|Screen share|Volume|Mute|Mute the sound|Mute me|Start rec|Louder|Next song|Play|Pause|Save|Undo|Copy|Paste|Search|Full screen|Home|Desk|Kitchen lights|Presentation|Meeting|Homework|Taxes 2026|Invoices|Visual Studio Code|Xcode|Terminal|Figma|Photoshop|Blender|Obsidian|Notion|Final Cut Pro|DaVinci Resolve|Premiere Pro|Audacity|Logic Pro|Firefox|Chrome|Safari|WhatsApp|Telegram|Signal|Netflix|YouTube|Twitch|Star|1|B0|\
            Schreibtisch|Aufgaben|Aufnahmen|Musik leiser|Arbeit|Lieferung|Live-Chat|Mikroskop|Mikrowelle|Bilder|Rechner|Lebensläufe|\
            Musique|Enregistrer|Enregistrements|Microbiologie|Dossiers|Direction|Directeur|Travail|Chat en direct|\
            Música|Grabaciones|Guardar|Trabajo|Grabado|Vivero|Microondas|Escritorio|Directo al trabajo|\
            Gravações|Trabalho|Salvar|Gravidade|Microsoft Excel|Viva|\
            Музыка|Работа|Записи|Записная книжка|Микроскоп|Микроволновка|Эфиопия|Почта|Фото|\
            マイクロソフト|マイクラ|マイクロソフト エッジ|音楽|仕事|写真|ダウンロード|ライブラリ|\
            마이크로소프트|마이크래프트|마이클 잭슨|음악|작업|사진|라이브러리|\
            微软|音乐|工作|照片|下载|直播间聊天|记录|\
            موسيقى|شكرًا|شكرًا لكم|مُوسِيقَى|مُدرّس|عمل|تسجيل الدخول|صور|مايكروسوفت|\
            संगीत|काम|फ़ोटो|माइक्रोसॉफ़्ट|लाइव चैट|\
            Mics|Studio 1|Camera 2|C++|Notepad++|C#|AC/DC|TV/Radio|On/Off|Tom & Jerry|50%|Q&A: ask me|Wi-Fi|my_folder|Rock’n’Roll|¡Vamos!|¿Qué?|Łódź|Þór|Đà Nẵng|Ứng dụng|Şarkılar|Poznámky|Țară|\
            YouTube動画|iPadの画面|OBS를 켜기|用Word打开|TikTok视频|Chromeを開く|BGM（夜）|「仕事」|カメラ・その2|\
            Открыть Chrome|USB-кабель|Документы|Загрузки|Калькулятор|Настройки|Сообщения|Календарь|Заметки|Игры|Видео|Браузер|Тише|Громче|Следующая песня|Пауза|Презентация|Домашняя работа|Учёба|Свет на кухне|Перерыв|Скоро начнём|Камера 1|Моя музыка|Рецепты|\
            المستندات|التنزيلات|الحاسبة|الإعدادات|الرسائل|التقويم|الملاحظات|الألعاب|فيديو|المتصفح|خفض الصوت|رفع الصوت|الأغنية التالية|إيقاف مؤقت|عرض تقديمي|الواجبات|الدراسة|أضواء المطبخ|استراحة|سنبدأ قريبا|الكاميرا ٢|موسيقاي|وصفات، حلويات|\
            दस्तावेज़|डाउनलोड|कैलकुलेटर|सेटिंग्स|संदेश|कैलेंडर|नोट्स|खेल|वीडियो|ब्राउज़र|आवाज़ कम|आवाज़ ज़्यादा|अगला गाना|रोकें|प्रस्तुति|गृहकार्य|पढ़ाई|रसोई की बत्ती|विराम|जल्द शुरू होगा|कैमरा २|मेरा संगीत|\
            書類|電卓|設定|メッセージ|カレンダー|メモ|ゲーム|動画|ブラウザ|音を小さく|音を大きく|次の曲|一時停止|プレゼン|宿題|勉強|台所の明かり|休憩中|まもなく開始|カメラ1号|レシピ|ひとりごと|エクセル|工場|口座|\
            문서|다운로드|계산기|설정|메시지|달력|메모|게임|동영상|브라우저|소리 줄이기|소리 키우기|다음 곡|일시 정지|발표 자료|숙제|공부|부엌 불|쉬는 시간|곧 시작합니다|카메라 2|요리법|\
            文档|计算器|设置|消息|日历|备忘录|游戏|视频|浏览器|调低音量|调高音量|下一首|暂停|演示文稿|作业|学习|厨房灯|休息一下|马上开始|摄像头2|食谱|工资|人口";
        let taken: Vec<_> = ORDINARY
            .split('|')
            .map(str::trim)
            .filter_map(|name| Some((name, refused(name)?)))
            .collect();
        assert_eq!(taken, []);
        assert!(ORDINARY.split('|').count() > 340);
        // Refused as well, though they mean something else. The person can
        // still give them.
        for harmless in [
            "Micro Center",
            "Record Player",
            "Screen Recording",
            "Mic Drop",
            "录制教程",
        ] {
            assert!(refused(harmless).is_some(), "{harmless}");
        }
    }
}
