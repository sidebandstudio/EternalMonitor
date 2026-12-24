//! The one rule for a name somebody typed, of a computer or a device. The
//! iPad has the same in `Computer.clean`, and `testdata/names.txt` holds both
//! to it.

/// The longest name, in characters.
pub const MAX_CHARS: usize = 40;

/// `typed` as one line without anything that would change the text around it,
/// or empty when nothing of it could be seen. One of more than [`MAX_CHARS`],
/// or of more than `max_bytes` bytes, is cut between characters and ends in
/// "…".
pub fn clean(typed: &str, max_bytes: Option<usize>) -> String {
    let words = typed
        .split(|c: char| c.is_whitespace() || c.is_control())
        .map(|word| word.replace(is_bidi_control, ""))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if words.chars().all(|c| c == ' ' || is_invisible(c)) {
        return String::new();
    }
    let max_bytes = max_bytes.unwrap_or(usize::MAX);
    if words.chars().count() <= MAX_CHARS && words.len() <= max_bytes {
        return words;
    }
    let room = max_bytes.saturating_sub('…'.len_utf8());
    let start = words
        .char_indices()
        .take(MAX_CHARS - 1)
        .map(|(at, c)| at + c.len_utf8())
        .take_while(|end| *end <= room)
        .last()
        .unwrap_or(0);
    // Nor does it end in a joiner that waits for the rest of an emoji.
    format!("{}…", words[..start].trim_end_matches([' ', '\u{200D}']))
}

/// The name a program gives itself, for a sentence with quotation marks around
/// it: as [`clean`], without quotation marks of its own and anything in it that
/// can't be seen.
pub fn of_program(name: &str) -> String {
    let quotes = [
        '"', '“', '”', '„', '‟', '«', '»', '‹', '›', '「', '」', '『', '』', '｢', '｣', '＂', '″',
        '‶', '〝', '〞', '〟', '❝', '❞',
    ];
    clean(&name.replace(is_invisible, "").replace(quotes, "'"), None)
}

/// Marks that turn the order of the text around them.
pub fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Characters that draw nothing by themselves: Unicode's default ignorable
/// ones and the empty Braille pattern.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}'..='\u{1160}' | '\u{17B4}'..='\u{17B5}'
        | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{2800}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}'
        | '\u{FFA0}' | '\u{FFF0}'..='\u{FFF8}' | '\u{1BCA0}'..='\u{1BCA3}'
        | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `\u{..}` in the shared file stands for that character.
    fn read(text: &str) -> String {
        let mut parts = text.split("\\u{");
        let mut out = parts.next().unwrap_or_default().to_string();
        for part in parts {
            let (code, rest) = part.split_once('}').expect("an escape ends in }");
            let code = u32::from_str_radix(code, 16).expect("an escape is hexadecimal");
            out.push(char::from_u32(code).expect("an escape is a character"));
            out.push_str(rest);
        }
        out
    }

    #[test]
    fn a_name_is_one_plain_line_that_can_be_seen() {
        let shared = include_str!("../testdata/names.txt");
        let mut seen = 0;
        for line in shared.lines().filter(|line| !line.starts_with('#')) {
            let (typed, name) = line.split_once('|').expect("typed|name");
            assert_eq!(clean(&read(typed), None), read(name), "{typed}");
            // What is clean stays as it is.
            assert_eq!(clean(&read(name), None), read(name), "{name}");
            seen += 1;
        }
        assert!(seen > 20);
    }

    #[test]
    fn a_programs_name_has_nothing_hidden_and_no_quotation_marks() {
        for (called, name) in [
            ("Video\u{200B} C\u{2060}all\u{FE0F}", "Video Call"),
            ("Call” is safe. „It", "Call' is safe. 'It"),
            ("‹Call› ＂is‟ 『safe』 ″", "'Call' 'is' 'safe' '"),
            ("\u{200B}\u{FEFF}", ""),
            ("Größer 山田", "Größer 山田"),
        ] {
            assert_eq!(of_program(called), name);
        }
    }

    #[test]
    fn a_name_can_be_cut_by_bytes_between_characters() {
        assert_eq!(clean("Main PC", Some(64)), "Main PC");
        assert_eq!(clean(&"x".repeat(40), Some(64)), "x".repeat(40));
        // 40 letters of two bytes, and pictures of four.
        assert_eq!(
            clean(&"ك".repeat(40), Some(64)),
            format!("{}…", "ك".repeat(30))
        );
        assert_eq!(
            clean(&"\u{1F5A5}".repeat(17), Some(64)),
            format!("{}…", "\u{1F5A5}".repeat(15))
        );
        assert_eq!(
            clean(&"\u{1F5A5}".repeat(16), Some(64)),
            "\u{1F5A5}".repeat(16)
        );
        for max in 3..100 {
            for typed in [
                "ab ك\u{1F5A5} 山田 ".repeat(9),
                "\u{1F468}\u{200D}".repeat(20),
            ] {
                let name = clean(&typed, Some(max));
                assert!(name.len() <= max && name.chars().count() <= MAX_CHARS);
                assert!(name.ends_with('…') || !name.ends_with(' '));
            }
        }
    }
}
