//! What the small window says while EternalMonitor is closed. The app writes it
//! next to the installer in its own language, before it starts the helper.
//! Only these texts come from there: the window shows them and does nothing
//! else with them.
use std::io;
use std::path::Path;

/// Next to the installer, one `key=value` per line.
const FILE: &str = "update-window.txt";
/// More than any of the texts needs in any language.
const LONGEST: usize = 160;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowWords {
    pub title: String,
    pub body: String,
    /// Instead of `body` when EternalMonitor stays closed afterwards.
    pub closing: String,
    /// Instead of either once it takes longer.
    pub slow: String,
    /// While Windows may ask about a driver.
    pub driver: String,
    /// While Windows asks for permission.
    pub asks: String,
    /// While the app starts again.
    pub opens: String,
    /// When it could not be started again.
    pub by_hand: String,
    pub right_to_left: bool,
    /// Somebody chose "Update and close".
    pub stays_closed: bool,
}

impl Default for WindowWords {
    fn default() -> Self {
        Self {
            title: "Updating EternalMonitor".into(),
            body: "It opens again by itself. About half a minute.".into(),
            closing: "After that it stays closed. Leave the PC on until then.".into(),
            slow: "Still working. This can take another minute.".into(),
            driver: "Still working. If Windows asks about a screen driver, choose Install.".into(),
            asks: "Windows asks now. Click Yes".into(),
            opens: "Opening EternalMonitor".into(),
            by_hand: "Open EternalMonitor from the Start menu".into(),
            right_to_left: false,
            stays_closed: false,
        }
    }
}

impl WindowWords {
    pub fn write(&self, dir: &Path) -> io::Result<()> {
        std::fs::write(dir.join(FILE), self.to_text())
    }

    /// The English ones for whatever is missing.
    pub fn read(dir: &Path) -> Self {
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap_or_default();
        Self::parse(&text)
    }

    fn to_text(&self) -> String {
        let flag = |on: bool| if on { "1" } else { "0" }.to_string();
        [
            ("title", self.title.clone()),
            ("body", self.body.clone()),
            ("closing", self.closing.clone()),
            ("slow", self.slow.clone()),
            ("driver", self.driver.clone()),
            ("asks", self.asks.clone()),
            ("opens", self.opens.clone()),
            ("by_hand", self.by_hand.clone()),
            ("right_to_left", flag(self.right_to_left)),
            ("stays_closed", flag(self.stays_closed)),
        ]
        .map(|(key, value)| format!("{key}={}\n", value.replace(['\r', '\n'], " ")))
        .concat()
    }

    fn parse(text: &str) -> Self {
        let mut words = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let said = value.trim();
            let shown = !said.is_empty()
                && said.chars().count() <= LONGEST
                && !said.chars().any(char::is_control);
            let place = match key.trim_start_matches('\u{feff}') {
                "right_to_left" => {
                    words.right_to_left = said == "1";
                    continue;
                }
                "stays_closed" => {
                    words.stays_closed = said == "1";
                    continue;
                }
                "title" => &mut words.title,
                "body" => &mut words.body,
                "closing" => &mut words.closing,
                "slow" => &mut words.slow,
                "driver" => &mut words.driver,
                "asks" => &mut words.asks,
                "opens" => &mut words.opens,
                "by_hand" => &mut words.by_hand,
                _ => continue,
            };
            if shown {
                *place = said.to_string();
            }
        }
        words
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_come_back_as_they_were_written() {
        let words = WindowWords {
            title: "EternalMonitor wird aktualisiert".into(),
            asks: "ويندوز يسألك الآن".into(),
            right_to_left: true,
            stays_closed: true,
            ..WindowWords::default()
        };
        assert_eq!(WindowWords::parse(&words.to_text()), words);
        let dir = tempfile_dir();
        words.write(&dir).unwrap();
        assert_eq!(WindowWords::read(&dir), words);
        std::fs::remove_file(dir.join(FILE)).unwrap();
        assert_eq!(WindowWords::read(&dir), WindowWords::default());
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn a_broken_file_leaves_the_english_words() {
        let long = "x".repeat(LONGEST + 1);
        let text = format!("title=\nbody={long}\nasks=a\u{7}b\nopens\nnonsense=1\nstays_closed=2");
        assert_eq!(WindowWords::parse(&text), WindowWords::default());
    }

    fn tempfile_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("em-window-words-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
