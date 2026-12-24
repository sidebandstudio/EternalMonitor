//! Programs, folders and web pages to open.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;

use super::source::{say, Do, Face, Group, Look, Now, Offer, Picture, Press, Source, Words};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Program {
    /// How the computer calls it: an app's id, never a path.
    pub app: String,
    pub name: String,
    pub icon: Option<Arc<Picture>>,
}

/// Folders everyone has: their name in the file and on the button.
type Place = (&'static str, fn() -> Words);
const PLACES: [Place; 6] = [
    ("downloads", || say("Downloads")),
    ("documents", || say("Documents")),
    ("pictures", || say("Pictures")),
    ("desktop", || say("Desktop")),
    ("music", || say("Your music")),
    ("videos", || say("Videos")),
];

pub(crate) enum Target<'a> {
    Program(&'a str),
    Folder(PathBuf),
    Web(&'a str),
}

pub(crate) trait Shell {
    /// The programs of this computer by name, and whether more are being
    /// looked for.
    fn programs(&mut self) -> (Arc<Vec<Program>>, bool);
    /// Someone reads the list: is anything new?
    fn look_again(&mut self) {}
    /// Waits for the first list, and says which of them opens web pages.
    fn browser(&mut self) -> Option<String>;
    fn place(&self, place: &str) -> Option<PathBuf>;
    fn open(&mut self, target: Target<'_>) -> bool;
}

pub(crate) struct Open<S> {
    shell: S,
    programs: Arc<Vec<Program>>,
    searching: bool,
}

impl<S: Shell> Open<S> {
    pub fn new(shell: S) -> Self {
        Self {
            shell,
            programs: Arc::default(),
            searching: true,
        }
    }

    fn known(&self, app: &str) -> Option<&Program> {
        self.programs.iter().find(|program| program.app == app)
    }

    fn folder(&self, what: &Do) -> Option<PathBuf> {
        match what.text("place") {
            Some(place) => self.shell.place(place),
            None => what.text("path").map(PathBuf::from),
        }
    }
}

fn program(program: &Program) -> Do {
    let with = json!({ "app": program.app, "name": program.name });
    Do::new("open", "program", with)
}

/// Programs a first page likes to have, in this order, after the browser.
const FAVOURITES: [&str; 20] = [
    "Spotify",
    "Discord",
    "Microsoft Teams",
    "Slack",
    "WhatsApp",
    "Zoom Workplace",
    "Outlook",
    "OBS Studio",
    "Visual Studio Code",
    "Adobe Photoshop",
    "Blender",
    "Figma",
    "Notion",
    "Obsidian",
    "Word",
    "Excel",
    "Steam",
    "File Explorer",
    "Calculator",
    "Finder",
];
const FIRST: usize = 3;

/// The button for a web page. Its address is all it opens: no other kind of
/// link, and nothing that isn't one.
pub fn web(address: &str) -> Result<Do, Words> {
    let address = address.trim();
    let address = if address.contains("://") {
        address.to_string()
    } else {
        format!("https://{address}")
    };
    let wrong = || say("This isn't the address of a web page.");
    host_of(&address).ok_or_else(wrong)?;
    Ok(Do::new("open", "web", json!({ "address": address })))
}

/// `www.` left out. None unless it is a web address.
pub(super) fn host_of(address: &str) -> Option<&str> {
    let (scheme, rest) = address.split_once("://")?;
    let web = scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http");
    let plain = address
        .chars()
        .all(|c| !c.is_whitespace() && !c.is_control() && !"\"<>\\^`{|}".contains(c));
    if !web || !plain || address.len() > 2_000 {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next()?;
    let named = host.split(':').next().is_some_and(|name| !name.is_empty());
    (named && !host.contains('@')).then(|| host.strip_prefix("www.").unwrap_or(host))
}

impl<S: Shell> Source for Open<S> {
    fn refresh(&mut self) {
        (self.programs, self.searching) = self.shell.programs();
    }

    fn offers(&mut self) -> Vec<Group> {
        self.shell.look_again();
        let programs = self.programs.iter().map(|found| Offer {
            what: program(found),
            face: face_of(found),
        });
        let places = PLACES
            .iter()
            .filter(|(place, _)| self.shell.place(place).is_some())
            .map(|(place, name)| Offer {
                what: Do::new("open", "folder", json!({ "place": place })),
                face: Face::new("folder", name()),
            });
        vec![
            Group {
                id: "programs",
                name: say("Programs"),
                offers: programs.collect(),
                searching: self.searching,
                note: None,
            },
            Group {
                id: "folders",
                name: say("Folders"),
                offers: places.collect(),
                searching: false,
                note: None,
            },
        ]
    }

    fn first(&mut self) -> Vec<Do> {
        let browser = self.shell.browser();
        self.refresh();
        let browser = browser.and_then(|app| self.known(&app));
        let mut first: Vec<_> = browser.into_iter().collect();
        for name in FAVOURITES {
            let found = self.programs.iter().find(|program| program.name == name);
            first.extend(found.filter(|found| !first.contains(found)));
        }
        first.into_iter().take(FIRST).map(program).collect()
    }

    fn face(&mut self, what: &Do) -> Face {
        match what.what.as_str() {
            "program" => {
                let found = what.text("app").and_then(|app| self.known(app));
                if let Some(found) = found {
                    return face_of(found);
                }
                let name = what.text("name").unwrap_or_default();
                let mut face = Face::new("program", Words::Name(name.into()));
                if !self.searching {
                    face.now = Now::new(Look::Gone, say("Not on this computer"));
                }
                face
            }
            "folder" => {
                let place = PLACES
                    .iter()
                    .find(|(place, _)| what.text("place") == Some(place));
                let name = match (place, self.folder(what)) {
                    (Some((_, name)), _) => name(),
                    (None, Some(path)) => {
                        let name = path.file_name().unwrap_or(path.as_os_str());
                        Words::Name(name.to_string_lossy().into())
                    }
                    (None, None) => return super::unknown_face(),
                };
                Face::new("folder", name)
            }
            "web" => {
                let host = what.text("address").and_then(host_of);
                host.map_or_else(super::unknown_face, |host| {
                    Face::new("web", Words::Name(host.into()))
                })
            }
            _ => super::unknown_face(),
        }
    }

    fn press(&mut self, what: &Do, _: &Press) -> Result<(), Words> {
        let opened = match what.what.as_str() {
            "program" => {
                let app = what.text("app").ok_or_else(super::unknown)?;
                if !self.searching && self.known(app).is_none() {
                    return Err(say("Not on this computer"));
                }
                self.shell.open(Target::Program(app))
            }
            "folder" => {
                let folder = self.folder(what).ok_or_else(super::unknown)?;
                if !folder.is_dir() {
                    return Err(say("The folder isn't there."));
                }
                self.shell.open(Target::Folder(folder))
            }
            "web" => {
                let address = what.text("address").ok_or_else(super::unknown)?;
                host_of(address).ok_or_else(super::unknown)?;
                self.shell.open(Target::Web(address))
            }
            _ => return Err(super::unknown()),
        };
        opened
            .then_some(())
            .ok_or_else(|| say("The computer couldn't open it."))
    }
}

fn face_of(program: &Program) -> Face {
    Face {
        picture: program.icon.clone(),
        ..Face::new("program", Words::Name(program.name.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::source::Part;
    use super::*;

    struct Fake {
        programs: Vec<&'static str>,
        searching: bool,
        opened: Vec<String>,
    }

    impl Shell for Fake {
        fn programs(&mut self) -> (Arc<Vec<Program>>, bool) {
            let programs = self.programs.iter().map(|name| Program {
                app: format!("id.{name}"),
                name: (*name).into(),
                icon: None,
            });
            (Arc::new(programs.collect()), self.searching)
        }
        fn browser(&mut self) -> Option<String> {
            Some("id.Firefox".into())
        }
        fn place(&self, place: &str) -> Option<PathBuf> {
            (place == "downloads").then(std::env::temp_dir)
        }
        fn open(&mut self, target: Target<'_>) -> bool {
            self.opened.push(match target {
                Target::Program(app) => app.into(),
                Target::Folder(path) => path.display().to_string(),
                Target::Web(address) => address.into(),
            });
            true
        }
    }

    fn open(programs: &[&'static str]) -> Open<Fake> {
        let mut open = Open::new(Fake {
            programs: programs.into(),
            searching: false,
            opened: Vec::new(),
        });
        open.refresh();
        open
    }

    #[test]
    fn the_first_page_has_the_browser_and_what_is_really_there() {
        let mut open = open(&["Blender", "Calculator", "Firefox", "Notepad", "Spotify"]);
        let first = open.first();
        let names: Vec<_> = first
            .iter()
            .map(|what| what.text("name").unwrap())
            .collect();
        assert_eq!(names, ["Firefox", "Spotify", "Blender"]);
    }

    #[test]
    fn a_program_that_is_not_there_says_so_and_does_not_open() {
        let mut open = open(&["Firefox"]);
        let gone = Do::new(
            "open",
            "program",
            json!({"app": "id.Paint", "name": "Paint"}),
        );
        let face = open.face(&gone);
        assert_eq!(face.name, Words::Name("Paint".into()));
        assert_eq!(face.now.look, Look::Gone);
        assert!(open.press(&gone, &Press::on(Part::Middle)).is_err());
        assert!(open.shell.opened.is_empty());
        // Not found yet isn't gone.
        open.shell.searching = true;
        open.refresh();
        assert_eq!(open.face(&gone).now.look, Look::Plain);
    }

    #[test]
    fn only_web_addresses_open_as_web_pages() {
        let mut open = open(&[]);
        for (typed, address, name) in [
            ("example.com", "https://example.com", "example.com"),
            (
                " https://www.example.com/a?b=c#d ",
                "https://www.example.com/a?b=c#d",
                "example.com",
            ),
            (
                "http://192.168.1.4:8080/",
                "http://192.168.1.4:8080/",
                "192.168.1.4:8080",
            ),
        ] {
            let what = web(typed).unwrap();
            assert_eq!(open.face(&what).name, Words::Name(name.into()));
            open.press(&what, &Press::on(Part::Middle)).unwrap();
            assert_eq!(open.shell.opened.last().unwrap(), address);
        }
        for wrong in [
            "",
            "https://",
            "file:///c:/windows",
            "calculator://",
            "https://a b",
            "https://user@example.com",
            "C:\\Windows\\notepad.exe",
            "https://a\"&calc",
        ] {
            assert!(web(wrong).is_err(), "{wrong}");
            let what = Do::new("open", "web", json!({ "address": wrong }));
            assert!(
                open.press(&what, &Press::on(Part::Middle)).is_err(),
                "{wrong}"
            );
        }
        assert_eq!(open.shell.opened.len(), 3);
    }

    #[test]
    fn a_folder_opens_only_when_it_is_there() {
        let mut open = open(&[]);
        let place = |place: &str| Do::new("open", "folder", json!({ "place": place }));
        assert_eq!(open.face(&place("downloads")).name, say("Downloads"));
        open.press(&place("downloads"), &Press::on(Part::Middle))
            .unwrap();
        let missing = Do::new("open", "folder", json!({"path": "/no/such/folder"}));
        assert!(open.press(&missing, &Press::on(Part::Middle)).is_err());
        assert_eq!(open.offers()[1].offers.len(), 1);
    }
}
