//! The programs of this computer, and opening things on it. What Windows and
//! macOS each do their own way is a [`System`].

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use super::open::{Program, Shell, Target};
use super::source::Picture;

/// A program installed meanwhile shows up in a list opened this much later.
const FRESH: Duration = Duration::from_secs(60);
/// The first page waits this long for the names of the programs.
const NAMES: Duration = Duration::from_secs(5);
/// How long a press waits to hear whether something opened. The next one
/// waits for it.
const OPENS: Duration = Duration::from_secs(1);

/// A program as the system lists it.
pub(super) struct Found<I> {
    pub app: String,
    pub name: String,
    /// What its icon is read from.
    pub item: I,
}

pub(super) trait System: Send + 'static {
    type Item;
    /// Runs `work` where the system can be asked.
    fn within<T>(work: impl FnOnce() -> T) -> T {
        work()
    }
    fn programs() -> Result<Vec<Found<Self::Item>>, String>;
    /// The id of the program that opens web pages.
    fn browser() -> Option<String>;
    /// A PNG of its icon.
    fn icon(item: &Self::Item) -> Option<Vec<u8>>;
    fn place(place: &str) -> Option<PathBuf>;
    /// What [`Self::open`] takes. None for something it must not open.
    fn file(target: Target<'_>) -> Option<OsString>;
    fn open(file: &OsStr) -> bool;
}

#[derive(Default)]
struct List {
    programs: Arc<Vec<Program>>,
    browser: Option<String>,
    named: bool,
    searching: bool,
    looked: Option<Instant>,
}

/// They are listed on a thread of their own: the icons take a few seconds.
pub(super) struct Explorer<S> {
    list: Arc<(Mutex<List>, Condvar)>,
    /// What the system is still busy opening. Pressed again, it isn't opened
    /// a second time.
    opening: Arc<Mutex<HashSet<OsString>>>,
    system: std::marker::PhantomData<S>,
}

impl<S: System> Explorer<S> {
    pub fn new() -> Self {
        let explorer = Self {
            list: Arc::default(),
            opening: Arc::default(),
            system: std::marker::PhantomData,
        };
        explorer.search();
        explorer
    }

    /// Lists the programs again, unless that was a moment ago.
    fn search(&self) {
        let mut list = self.list.0.lock();
        let recent = list.looked.is_some_and(|at| at.elapsed() < FRESH);
        if list.searching || recent {
            return;
        }
        list.searching = true;
        drop(list);
        let into = Arc::clone(&self.list);
        std::thread::spawn(move || {
            if let Err(error) = S::within(|| look::<S>(&into)) {
                tracing::warn!(%error, "Could not list the programs");
            }
            let mut list = into.0.lock();
            list.named = true;
            list.searching = false;
            list.looked = Some(Instant::now());
            into.1.notify_all();
        });
    }
}

fn look<S: System>(into: &(Mutex<List>, Condvar)) -> Result<(), String> {
    let mut found = S::programs()?;
    found.sort_by_cached_key(|found| found.name.to_lowercase());
    let before = Arc::clone(&into.0.lock().programs);
    let mut programs: Vec<_> = found
        .iter()
        .map(|found| Program {
            app: found.app.clone(),
            name: found.name.clone(),
            icon: before
                .iter()
                .find(|program| program.app == found.app)
                .and_then(|program| program.icon.clone()),
        })
        .collect();
    let browser = S::browser();
    {
        let mut list = into.0.lock();
        list.programs = Arc::new(programs.clone());
        list.browser = browser;
        list.named = true;
        into.1.notify_all();
    }
    for (program, found) in programs.iter_mut().zip(&found) {
        if program.icon.is_none() {
            program.icon = S::icon(&found.item).map(Picture::new);
        }
    }
    into.0.lock().programs = Arc::new(programs);
    Ok(())
}

impl<S: System> Shell for Explorer<S> {
    fn programs(&mut self) -> (Arc<Vec<Program>>, bool) {
        let list = self.list.0.lock();
        (Arc::clone(&list.programs), list.searching)
    }

    fn look_again(&mut self) {
        self.search();
    }

    fn browser(&mut self) -> Option<String> {
        let mut list = self.list.0.lock();
        let until = Instant::now() + NAMES;
        while !list.named && !self.list.1.wait_until(&mut list, until).timed_out() {}
        list.browser.clone()
    }

    fn place(&self, place: &str) -> Option<PathBuf> {
        S::place(place)
    }

    fn open(&mut self, target: Target<'_>) -> bool {
        let Some(file) = S::file(target) else {
            return false;
        };
        if !self.opening.lock().insert(file.clone()) {
            return true;
        }
        // Its own thread: a slow program must not hold up the next press.
        let (tell, told) = mpsc::channel();
        let opening = Arc::clone(&self.opening);
        std::thread::spawn(move || {
            let opened = S::within(|| S::open(&file));
            if !opened {
                tracing::warn!("The computer did not open what a button asked for");
            }
            opening.lock().remove(&file);
            let _ = tell.send(opened);
        });
        // No answer yet is no failure.
        told.recv_timeout(OPENS).unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    static OPENED: AtomicU32 = AtomicU32::new(0);
    static SLOW: Mutex<()> = Mutex::new(());

    struct Fake;

    impl System for Fake {
        type Item = Option<Vec<u8>>;
        fn programs() -> Result<Vec<Found<Self::Item>>, String> {
            let found = |app: &str, name: &str, item| Found {
                app: app.into(),
                name: name.into(),
                item,
            };
            Ok(vec![
                found("paint.app", "Paint", Some(vec![1])),
                found("browser.app", "browser", None),
            ])
        }
        fn browser() -> Option<String> {
            Some("browser.app".into())
        }
        fn icon(item: &Self::Item) -> Option<Vec<u8>> {
            item.clone()
        }
        fn place(_: &str) -> Option<PathBuf> {
            None
        }
        fn file(target: Target<'_>) -> Option<OsString> {
            match target {
                Target::Program(app) => Some(app.into()),
                _ => None,
            }
        }
        fn open(file: &OsStr) -> bool {
            OPENED.fetch_add(1, Ordering::SeqCst);
            drop(SLOW.lock());
            file != "broken.app"
        }
    }

    #[test]
    fn programs_have_their_names_first_and_then_their_icons() {
        let mut explorer = Explorer::<Fake>::new();
        assert_eq!(explorer.browser(), Some("browser.app".into()));
        let programs = loop {
            if let (programs, false) = explorer.programs() {
                break programs;
            }
            std::thread::yield_now();
        };
        let names: Vec<_> = programs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["browser", "Paint"]);
        assert!(programs[0].icon.is_none() && programs[1].icon.is_some());
    }

    #[test]
    fn what_is_still_opening_is_not_opened_twice() {
        let mut explorer = Explorer::<Fake>::new();
        assert!(!explorer.open(Target::Web("https://example.com")));
        assert!(!explorer.open(Target::Program("broken.app")));
        assert_eq!(OPENED.load(Ordering::SeqCst), 1);
        let slow = SLOW.lock();
        assert!(explorer.open(Target::Program("slow.app")));
        assert!(explorer.open(Target::Program("slow.app")));
        assert_eq!(OPENED.load(Ordering::SeqCst), 2);
        drop(slow);
        while !explorer.opening.lock().is_empty() {
            std::thread::yield_now();
        }
        assert!(explorer.open(Target::Program("slow.app")));
        assert_eq!(OPENED.load(Ordering::SeqCst), 3);
    }
}
