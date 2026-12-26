//! Whose the window's bar may be: the header's only while the page is really
//! painted, because on Windows its buttons are part of the page. Until then,
//! and when it stops, the system's own bar is there. It can also be asked for
//! without seeing the window: with [`NORMAL_ARG`], with `normal_title_bar` in
//! settings.json, and it comes by itself after a start that ended before a
//! page was painted.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tracing::{info, warn};

use crate::settings::SettingsFile;

/// Starts EternalMonitor with the system's window bar, and leaves it at that.
/// A window that is already open gets it too.
pub const NORMAL_ARG: &str = "--normal-title-bar";

/// In the settings folder from a start with our bar until a page is painted.
const STARTS: &str = "own-bar-starts";

/// Passes and time with nothing painted, until that counts as broken. Windows
/// may keep a picture back for a second.
const SILENT_PASSES: u32 = 5;
const SILENT_FOR: Duration = Duration::from_secs(3);
/// Passes further apart than this had something in between, such as the tray.
const APART: Duration = Duration::from_secs(2);
/// Once it was broken, this much has to go well before it counts as working.
const STEADY_FOR: Duration = Duration::from_secs(3);
const STEADY_PICTURES: u64 = 10;

pub fn asked_for<T: AsRef<str>>(args: impl IntoIterator<Item = T>) -> bool {
    args.into_iter().any(|arg| arg.as_ref() == NORMAL_ARG)
}

/// What the painter counts since the app started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::gui) struct Counts {
    /// Pictures given to the system to show.
    pub(in crate::gui) presented: u64,
    /// Graphics devices lost, and tries to replace one that failed.
    pub(in crate::gui) lost: u64,
}

/// Whether the page is painted, from pass to pass.
#[derive(Debug, Default)]
pub(in crate::gui) struct Painting {
    counts: Counts,
    works: bool,
    broke: bool,
    /// Since when, and since which picture, it goes well again.
    steady: Option<(Instant, u64)>,
    /// Passes without a picture: since when, how many, and the last one.
    silent: Option<(Instant, u32, Instant)>,
}

impl Painting {
    /// At the start of each pass, with what the ones before it counted.
    pub(in crate::gui) fn pass(&mut self, now: Instant, counts: Counts) {
        let before = std::mem::replace(&mut self.counts, counts);
        if counts.lost != before.lost {
            self.silent = None;
            self.fails();
        } else if counts.presented == before.presented {
            self.nothing_came(now);
        } else {
            self.silent = None;
            let (since, first) = *self.steady.get_or_insert((now, counts.presented));
            let steady = now.duration_since(since) >= STEADY_FOR
                && counts.presented - first >= STEADY_PICTURES;
            if !self.broke || steady {
                self.works = true;
                self.broke = false;
            }
        }
    }

    fn nothing_came(&mut self, now: Instant) {
        let (since, passes, last) = self.silent.unwrap_or((now, 0, now));
        if now.duration_since(last) > APART {
            self.silent = Some((now, 1, now));
            return;
        }
        self.silent = Some((since, passes + 1, now));
        if passes + 1 >= SILENT_PASSES && now.duration_since(since) >= SILENT_FOR {
            self.fails();
        }
    }

    fn fails(&mut self) {
        self.works = false;
        self.broke = true;
        self.steady = None;
    }

    /// Pictures come.
    pub(in crate::gui) fn works(&self) -> bool {
        self.works
    }

    /// They came to an end, or never began though they should have.
    pub(in crate::gui) fn is_broken(&self) -> bool {
        self.broke
    }
}

/// This start's choice.
pub(in crate::gui) struct Start {
    /// The header may be the bar.
    pub(in crate::gui) ours: bool,
    note: Option<PathBuf>,
}

impl Start {
    /// Read before the window is made.
    pub(in crate::gui) fn read() -> Self {
        let asked = asked_for(std::env::args());
        let normal = asked || SettingsFile::load().normal_title_bar;
        Self::with(crate::settings::app_data_dir().as_deref(), normal)
    }

    fn with(folder: Option<&Path>, normal: bool) -> Self {
        let note = folder.map(|folder| folder.join(STARTS));
        let ended_early = note.as_ref().is_some_and(|note| note.exists());
        if ended_early {
            info!(
                "The last start ended before a page was painted; keeping the system's window bar"
            );
        }
        let ours = !normal && !ended_early;
        // One that stays from the last start stays until a page is painted.
        if let Some(note) = note.as_ref().filter(|_| ours) {
            if let Err(error) = std::fs::write(note, []) {
                warn!(%error, "Could not note that the window starts with its own bar");
            }
        }
        Self { ours, note }
    }

    /// A page is painted, whoever has the bar.
    pub(in crate::gui) fn painted(&mut self) {
        if let Some(note) = self.note.take() {
            let _ = std::fs::remove_file(note);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS: Duration = Duration::from_millis(200);

    /// Passes 200 ms apart, as the window makes them by itself.
    struct Window {
        painting: Painting,
        now: Instant,
        counts: Counts,
    }

    impl Window {
        fn opens() -> Self {
            let mut window = Self {
                painting: Painting::default(),
                now: Instant::now(),
                counts: Counts::default(),
            };
            // Before the first page there is nothing to go by.
            window.painting.pass(window.now, window.counts);
            assert!(!window.painting.works() && !window.painting.is_broken());
            window
        }

        fn passes(&mut self, number: u64, pictures: u64) {
            for _ in 0..number {
                self.now += PASS;
                self.counts.presented += pictures;
                self.painting.pass(self.now, self.counts);
            }
        }

        fn loses_its_device(&mut self) {
            self.counts.lost += 1;
            self.passes(1, 0);
        }
    }

    #[test]
    fn the_first_picture_is_enough_at_the_start() {
        let mut window = Window::opens();
        window.passes(1, 1);
        assert!(window.painting.works());
    }

    #[test]
    fn a_lost_device_counts_at_once_and_the_next_one_has_to_last() {
        let mut window = Window::opens();
        window.passes(10, 1);
        window.loses_its_device();
        assert!(window.painting.is_broken() && !window.painting.works());
        window.passes(10, 1);
        assert!(window.painting.is_broken(), "2 seconds are no proof");
        // One that dies again and again never gets there.
        for _ in 0..5 {
            window.loses_its_device();
            window.passes(10, 1);
            assert!(window.painting.is_broken());
        }
        window.passes(6, 1);
        assert!(window.painting.works() && !window.painting.is_broken());
    }

    #[test]
    fn a_device_lost_with_the_first_page_counts_too() {
        let mut window = Window::opens();
        window.loses_its_device();
        assert!(window.painting.is_broken());
        window.passes(100, 0);
        assert!(window.painting.is_broken(), "blank for good");
    }

    #[test]
    fn a_page_that_stays_blank_without_an_error_counts_after_three_seconds() {
        for pictures_before in [0, 10] {
            let mut window = Window::opens();
            window.passes(pictures_before, 1);
            window.passes(14, 0);
            assert!(!window.painting.is_broken());
            window.passes(2, 0);
            assert!(window.painting.is_broken());
        }
    }

    #[test]
    fn a_window_that_was_away_starts_counting_again() {
        let mut window = Window::opens();
        window.passes(10, 1);
        for _ in 0..10 {
            window.passes(3, 0);
            // In the tray, where nothing is painted.
            window.now += Duration::from_secs(60);
        }
        assert!(window.painting.works());
    }

    #[test]
    fn a_start_that_ended_before_a_page_has_the_systems_bar_until_one_is_painted() {
        let folder = std::env::temp_dir().join(format!("eternal-bar-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let start = |normal| Start::with(Some(&folder), normal);
        // Each of these ends without a page.
        assert!(start(false).ours);
        assert!(!start(false).ours);
        assert!(!start(false).ours, "still nothing painted");
        let mut start_that_paints = start(false);
        assert!(!start_that_paints.ours);
        start_that_paints.painted();
        assert!(start(false).ours, "tried again after a good start");
        std::fs::remove_file(folder.join(STARTS)).unwrap();
        // The system's bar was wanted: nothing to find out.
        assert!(!start(true).ours);
        assert!(!folder.join(STARTS).exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn it_can_be_asked_for_beside_other_arguments() {
        assert!(asked_for(["host", "9877", "--normal-title-bar"]));
        assert!(!asked_for([
            "host",
            "--normal-title-bar=0",
            "normal-title-bar"
        ]));
    }
}
