//! Which key types a character on the Mac's keyboard layout, for a shortcut
//! from the client's on-screen keyboard.
//!
//! Such a shortcut arrives as the key that types its character on a US
//! keyboard ([`KEY_TYPED`](eternal_wire::v2::control::KEY_TYPED)). On another
//! layout that position can type something else: Cmd+A would be Cmd+Q on a
//! French one. Keys of a hardware keyboard are positions already and never
//! come through here.

/// Which of the modifiers that change a key's character are held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Held {
    pub shift: bool,
    pub command: bool,
    pub option: bool,
}

/// A key and what it types with nothing, Shift, Command, and both held, and
/// with Option, without and with Shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutKey {
    kvk: u16,
    plain: Option<char>,
    shift: Option<char>,
    command: Option<char>,
    command_shift: Option<char>,
    option: Option<char>,
    option_shift: Option<char>,
}

/// What the keys of one layout type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLayout {
    keys: Vec<LayoutKey>,
}

/// A key to press, and whether its character needs Shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stroke {
    pub kvk: u16,
    pub shift: bool,
}

/// The keys that type characters: `kVK_ANSI_A` to `kVK_ANSI_Grave` without
/// Return, Tab and Space. The keypad stays out, since its digits are other
/// shortcuts.
fn character_keys() -> impl Iterator<Item = u16> {
    (0x00..=0x32).filter(|kvk| !matches!(kvk, 0x24 | 0x30 | 0x31))
}

impl KeyLayout {
    /// `types` says what a key types with the given modifiers held.
    pub fn new(types: impl Fn(u16, Held) -> Option<char>) -> Self {
        let keys = character_keys()
            .map(|kvk| {
                let held = |shift, command, option| Held {
                    shift,
                    command,
                    option,
                };
                let with = |shift, command| types(kvk, held(shift, command, false));
                let with_option = |shift| types(kvk, held(shift, false, true));
                LayoutKey {
                    kvk,
                    plain: with(false, false),
                    shift: with(true, false),
                    command: with(false, true),
                    command_shift: with(true, true),
                    option: with_option(false),
                    option_shift: with_option(true),
                }
            })
            .collect();
        Self { keys }
    }

    /// The key that types `character`, without Shift if there is a choice.
    ///
    /// With Command held, what the layout types then comes first: Russian
    /// and Greek layouts type Latin letters under Command, and one Dvorak
    /// layout turns into US. Keys that change under Command don't count for
    /// what they type without it.
    pub fn find(&self, character: char, command: bool) -> Option<Stroke> {
        let first = |shift: bool, types: fn(&LayoutKey) -> Option<char>, any: bool| {
            self.keys
                .iter()
                .filter(|key| any || key.command == key.plain)
                .find(|key| types(key) == Some(character))
                .map(|key| Stroke {
                    kvk: key.kvk,
                    shift,
                })
        };
        let under_command = || {
            first(false, |key| key.command, true)
                .or_else(|| first(true, |key| key.command_shift, true))
        };
        command
            .then(under_command)
            .flatten()
            .or_else(|| first(false, |key| key.plain, !command))
            .or_else(|| first(true, |key| key.shift, !command))
    }

    /// The key that types `character` only with Option, as `[` on a German
    /// keyboard.
    pub fn with_option(&self, character: char) -> Option<Stroke> {
        let found = |shift: bool, types: fn(&LayoutKey) -> Option<char>| {
            let mut keys = self.keys.iter();
            let key = keys.find(|key| types(key) == Some(character))?;
            Some(Stroke {
                kvk: key.kvk,
                shift,
            })
        };
        found(false, |key| key.option).or_else(|| found(true, |key| key.option_shift))
    }

    /// Whether `kvk` types one of the letters shortcuts are made of.
    pub fn is_letter(&self, kvk: u16, command: bool) -> bool {
        self.keys.iter().any(|key| {
            let types = if command { key.command } else { key.plain };
            key.kvk == kvk && types.is_some_and(|typed| typed.is_ascii_alphabetic())
        })
    }

    /// What `kvk` types with `held`.
    pub fn typed(&self, kvk: u16, held: Held) -> Option<char> {
        let key = self.keys.iter().find(|key| key.kvk == kvk)?;
        match (held.shift, held.command, held.option) {
            (false, _, true) => key.option,
            (true, _, true) => key.option_shift,
            (false, false, _) => key.plain,
            (true, false, _) => key.shift,
            (false, true, _) => key.command,
            (true, true, _) => key.command_shift,
        }
    }

    /// The key for a shortcut's character. `Some(shift)` says whether Shift
    /// belongs to it here, whatever the US keyboard needs; a letter keeps
    /// the Shift the user asked for (`None`). A digit is its key alone, also
    /// where typing it takes Shift, as on a French keyboard: Cmd+3 with
    /// Shift is a picture of the screen. `None` if no key types it, as
    /// for `a` on an Arabic layout without Command: the US position stands
    /// then, as macOS has it for shortcuts.
    pub fn shortcut(&self, character: char, command: bool) -> Option<(u16, Option<bool>)> {
        let letter = character.is_ascii_alphabetic();
        let stroke = self.find(character.to_ascii_lowercase(), command)?;
        match (letter, stroke.shift) {
            (true, true) => None,
            (true, false) => Some((stroke.kvk, None)),
            (false, shift) => {
                let digit = character.is_ascii_digit();
                Some((stroke.kvk, Some(shift && !digit)))
            }
        }
    }
}

/// What a US keyboard types with the key of a HID usage: the character the
/// client meant (`KeyboardRelayMachine.asciiKey` is the way back). `None`
/// for keys that type none, and for Space, which is one key everywhere.
pub fn us_character(usage: u16, shift: bool) -> Option<char> {
    const DIGITS: (&[u8; 10], &[u8; 10]) = (b"1234567890", b"!@#$%^&*()");
    const LEFT: (&[u8; 5], &[u8; 5]) = (b"-=[]\\", b"_+{}|");
    const RIGHT: (&[u8; 6], &[u8; 6]) = (b";'`,./", b":\"~<>?");
    let pick = |plain: &[u8], shifted: &[u8], first: u16| {
        let row = if shift { shifted } else { plain };
        Some(char::from(row[usize::from(usage - first)]))
    };
    match usage {
        0x04..=0x1d => {
            let letter = b'a' + (usage - 0x04) as u8;
            Some(char::from(if shift {
                letter.to_ascii_uppercase()
            } else {
                letter
            }))
        }
        0x1e..=0x27 => pick(DIGITS.0, DIGITS.1, 0x1e),
        0x2d..=0x31 => pick(LEFT.0, LEFT.1, 0x2d),
        0x33..=0x38 => pick(RIGHT.0, RIGHT.1, 0x33),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A layout from what its keys type in the order of their codes, `_`
    /// for the three keys that type nothing.
    fn layout(plain: &str, shift: &str, command: &str, command_shift: &str) -> KeyLayout {
        let rows =
            [plain, shift, command, command_shift].map(|row| row.chars().collect::<Vec<_>>());
        for row in &rows {
            assert_eq!(row.len(), 0x33);
        }
        KeyLayout::new(|kvk, held| {
            let row = usize::from(held.shift) + 2 * usize::from(held.command);
            Some(rows[row][usize::from(kvk)])
        })
    }

    /// As macOS 15 gives it.
    pub(crate) fn french() -> KeyLayout {
        let plain = "qsdfhgwxcv@bazeryt&é\"'§(-çè)!à$ou^ip_ljùkm`;=n,:__<";
        let shift = "QSDFHGWXCV#BAZERYT123465_97°80*OU¨IP_LJ%KM£.+N?/__>";
        layout(plain, shift, plain, shift)
    }

    /// As macOS 15 gives it: Latin under Command.
    pub(crate) fn russian() -> KeyLayout {
        layout(
            "фыварпячсм>ийцукне123465=97-80ъщгхшз_доэлжёб/тью__]",
            "ФЫВАРПЯЧСМ<ИЙЦУКНЕ!\"№%,:+(._;)ЪЩГХШЗ_ДОЭЛЖЁБ?ТЬЮ__[",
            "asdfhgzxcv§bqweryt123465=97-80]ou[ip_lj'k;\\,/nm.__`",
            "ASDFHGZXCV±BQWERYT!@#$^%+(&_*)}OU{IP_LJ\"K:|<?NM>__~",
        )
    }

    #[test]
    fn a_letter_is_found_by_what_the_key_types_and_keeps_its_shift() {
        for command in [true, false] {
            for (letter, kvk) in [
                ('a', 0x0c),
                ('q', 0x00),
                ('z', 0x0d),
                ('w', 0x06),
                ('m', 0x29),
            ] {
                assert_eq!(french().shortcut(letter, command), Some((kvk, None)));
                let upper = letter.to_ascii_uppercase();
                assert_eq!(french().shortcut(upper, command), Some((kvk, None)));
            }
        }
    }

    #[test]
    fn a_sign_takes_the_shift_this_layout_needs_and_a_digit_none() {
        for (character, kvk, shift) in [
            ('1', 0x12, false),
            ('3', 0x14, false),
            ('0', 0x1d, false),
            ('.', 0x2b, true),
            ('/', 0x2f, true),
            ('+', 0x2c, true),
            (',', 0x2e, false),
            ('=', 0x2c, false),
            ('_', 0x18, true),
        ] {
            let found = french().shortcut(character, true);
            assert_eq!(found, Some((kvk, Some(shift))), "{character}");
        }
        assert_eq!(french().shortcut('~', true), None);
    }

    #[test]
    fn a_layout_that_turns_latin_under_command_is_used_as_it_is_then() {
        assert_eq!(russian().shortcut('a', true), Some((0x00, None)));
        assert_eq!(russian().shortcut('/', true), Some((0x2c, Some(false))));
        assert_eq!(russian().shortcut('?', true), Some((0x2c, Some(true))));
        // With Control or Option alone no key types an `a`.
        assert_eq!(russian().shortcut('a', false), None);
        // `%` is Shift and 4 without Command, but not with it.
        assert_eq!(russian().shortcut('%', false), Some((0x15, Some(true))));
        assert_eq!(russian().shortcut('%', true), Some((0x17, Some(true))));
    }

    #[test]
    fn the_us_characters_are_the_ones_the_client_sends() {
        let typed: String = (0x04..=0x38)
            .filter_map(|u| us_character(u, false))
            .collect();
        let shifted: String = (0x04..=0x38)
            .filter_map(|u| us_character(u, true))
            .collect();
        assert_eq!(typed, "abcdefghijklmnopqrstuvwxyz1234567890-=[]\\;'`,./");
        assert_eq!(shifted, "ABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()_+{}|:\"~<>?");
        for usage in [0x00, 0x28, 0x2a, 0x2b, 0x2c, 0x32, 0x39, 0x59, 0xe0, 0xffff] {
            assert_eq!(us_character(usage, false), None, "{usage:#x}");
        }
    }
}
