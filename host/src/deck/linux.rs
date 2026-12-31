//! Only a desktop started with Deck permission gets these sources. Desktop
//! entries are launched by GIO, never interpreted as command lines here.
mod media;

use super::{
    explorer::{Explorer, Found, System},
    keys::{Keyboard, Keys, Mod, Shortcuts},
    music::Music,
    open::{Open, Target},
    sound::{Card, Sound},
    source::{say, Do, Face, Group, Look, Now, Press, Source, Words},
    speakers::{self, Device, Hal, Side, Speakers},
    Computer, Deck, Ready,
};
use crate::{
    capture::linux::{self, portal, Host},
    updates::SharedSession,
};
use gio::{glib, prelude::*, AppInfo, AppLaunchContext};
use serde_json::Value;
use std::sync::Arc;
use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    process::Command,
};

impl Deck {
    pub(crate) fn on_linux(host: Arc<Host>, session: SharedSession) -> Self {
        let deck = Self::with(move || {
            let pc = Computer::new(ready)
                .with("sound", || {
                    Pulsed::new(Sound::new(Speakers::noting(Pulse)), pactl_works)
                })
                .with("music", || {
                    let playerctl = |args: &[&str]| run("playerctl", args);
                    Music::new(media::Media::new(playerctl, media::caches()))
                })
                .with("open", || Open::new(Explorer::<Desktop>::new()));
            if host.options.input {
                let keyboard = KeyboardTarget {
                    host: host.clone(),
                    session: session.clone(),
                    grant: Arc::default(),
                };
                // These run on separate workers. A tablet or buttons-only
                // session needs a single portal prompt for both sets of keys.
                let pencil = keyboard.clone();
                pc.with("keys", move || Shortcuts(keyboard))
                    .with(super::pencil::BY, move || super::pencil::Pencil(pencil))
            } else {
                pc
            }
        })
        .turning_off(|| speakers::noted(|| Pulse));
        deck.obs.use_desktop_keyring();
        deck
    }
}

fn obs_item() -> std::collections::HashMap<&'static str, &'static str> {
    std::collections::HashMap::from([
        ("application", crate::build_identity::SECRET_APP),
        ("purpose", "obs-local-websocket"),
    ])
}

pub(super) fn saved_obs() -> Option<String> {
    let value =
        libsecret::password_lookup_binary_sync(None, obs_item(), gio::Cancellable::NONE).ok()??;
    String::from_utf8(value.get()).ok()
}

pub(super) fn save_obs(password: Option<&str>) -> Result<(), glib::Error> {
    if let Some(password) = password {
        libsecret::password_store_sync(
            None,
            obs_item(),
            Some(libsecret::COLLECTION_DEFAULT),
            &format!("{} OBS connection", crate::build_identity::NAME),
            password,
            gio::Cancellable::NONE,
        )
    } else {
        libsecret::password_clear_sync(None, obs_item(), gio::Cancellable::NONE)
    }
}

fn ready() -> Ready {
    if crate::input::linux::locked() {
        Ready::Locked
    } else {
        Ready::Yes
    }
}

/// What a program that was asked gave.
#[derive(Debug, Clone, PartialEq)]
enum Ran {
    /// It isn't installed, or may not be started.
    Missing,
    /// It failed, and said this.
    Failed(String),
    Out(String),
}

fn run(program: &str, args: &[&str]) -> Ran {
    use std::io::ErrorKind;
    match Command::new(program).args(args).output() {
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::PermissionDenied
            ) =>
        {
            Ran::Missing
        }
        Err(_) => Ran::Failed(String::new()),
        Ok(out) if out.status.success() => {
            Ran::Out(String::from_utf8_lossy(&out.stdout).into_owned())
        }
        Ok(out) => Ran::Failed(String::from_utf8_lossy(&out.stderr).into_owned()),
    }
}

fn read(program: &str, args: &[&str]) -> Option<String> {
    match run(program, args) {
        Ran::Out(out) => Some(out.trim().to_owned()),
        _ => None,
    }
}

struct Pulse;
fn list(side: Side) -> Vec<Value> {
    let kind = if side == Side::Output {
        "sinks"
    } else {
        "sources"
    };
    read("pactl", &["-f", "json", "list", kind])
        .and_then(|out| serde_json::from_str(&out).ok())
        .unwrap_or_default()
}
fn find(id: Device, side: Side) -> Option<Value> {
    list(side).into_iter().find(|d| d["index"] == id)
}
fn set(device: Device, side: Side, property: &str, value: &str) -> bool {
    let what = if side == Side::Output {
        "sink"
    } else {
        "source"
    };
    read(
        "pactl",
        &[
            &format!("set-{what}-{property}"),
            &device.to_string(),
            value,
        ],
    )
    .is_some()
}
impl Hal for Pulse {
    fn name(&self, id: Device) -> String {
        find(id, Side::Input)
            .and_then(|d| d["name"].as_str().map(str::to_owned))
            .unwrap_or_default()
    }
    fn used(&self, side: Side) -> Option<Device> {
        let name = read(
            "pactl",
            &[if side == Side::Output {
                "get-default-sink"
            } else {
                "get-default-source"
            }],
        )?;
        let d = list(side).into_iter().find(|d| d["name"] == name)?;
        d["index"].as_u64()?.try_into().ok()
    }
    fn microphones(&self) -> Vec<Device> {
        list(Side::Input)
            .iter()
            .filter(|d| {
                d["name"].as_str().is_some_and(|s| !s.ends_with(".monitor"))
                    && d["properties"]["device.class"] != "monitor"
            })
            .filter_map(|d| d["index"].as_u64()?.try_into().ok())
            .collect()
    }
    fn runs(&self, id: Device) -> bool {
        find(id, Side::Input).is_some_and(|d| d["state"] == "RUNNING")
    }
    fn volume(&self, id: Device, side: Side) -> Option<f32> {
        let data = find(id, side)?;
        let high = data["volume"]
            .as_object()?
            .values()
            .filter_map(|v| v["value"].as_u64())
            .max()?;
        Some((high as f32 / 65536.).min(1.))
    }
    fn set_volume(&mut self, id: Device, side: Side, volume: f32) -> bool {
        set(
            id,
            side,
            "volume",
            &format!("{:.0}%", 100. * volume.clamp(0., 1.)),
        )
    }
    fn muted(&self, id: Device, side: Side) -> Option<bool> {
        find(id, side)?["mute"].as_bool()
    }
    fn set_muted(&mut self, id: Device, side: Side, muted: bool) -> bool {
        set(id, side, "mute", if muted { "1" } else { "0" })
    }
    fn silent_at_zero(&self, _: Device) -> bool {
        true
    }
}

/// Whether `pactl` lists the devices as JSON, as everything above does.
/// Older ones can't, and without a sound server it lists nothing.
fn pactl_works() -> bool {
    ["sinks", "sources"]
        .into_iter()
        .all(|kind| lists_devices(run("pactl", &["-f", "json", "list", kind])))
}

fn lists_devices(ran: Ran) -> bool {
    matches!(ran, Ran::Out(out) if serde_json::from_str::<Vec<Value>>(&out).is_ok())
}

/// The sound, unless `pactl` can't tell of it. Then nothing is said about
/// speakers or microphones, and nothing is changed.
struct Pulsed<C, P> {
    sound: Sound<C>,
    works: P,
    usable: bool,
}

impl<C: Card, P: FnMut() -> bool> Pulsed<C, P> {
    fn new(sound: Sound<C>, works: P) -> Self {
        Self {
            sound,
            works,
            usable: false,
        }
    }

    fn mark(&self, face: &mut Face, what: &Do) {
        let ours = matches!(what.what.as_str(), "volume" | "mute" | "microphone");
        if ours && !self.usable {
            face.now = Now::new(Look::Gone, say("Unavailable"));
        }
    }
}

impl<C: Card, P: FnMut() -> bool> Source for Pulsed<C, P> {
    fn refresh(&mut self) {
        self.usable = (self.works)();
        if self.usable {
            self.sound.refresh();
        }
    }

    fn offers(&mut self) -> Vec<Group> {
        let mut groups = self.sound.offers();
        for offer in groups.iter_mut().flat_map(|group| &mut group.offers) {
            self.mark(&mut offer.face, &offer.what);
        }
        groups
    }

    fn first(&mut self) -> Vec<Do> {
        self.sound.first()
    }

    fn face(&mut self, what: &Do) -> Face {
        let mut face = self.sound.face(what);
        self.mark(&mut face, what);
        face
    }

    fn press(&mut self, what: &Do, press: &Press) -> Result<(), Words> {
        self.usable = (self.works)();
        if !self.usable {
            return Err(say("Unavailable"));
        }
        self.sound.press(what, press)
    }
}

struct Desktop;
const SIDE: i32 = 128;

fn themed(icon: &gio::Icon, theme: Option<&str>) -> Option<PathBuf> {
    if let Some(file) = icon.downcast_ref::<gio::FileIcon>() {
        return file.file().path();
    }
    let names = icon.downcast_ref::<gio::ThemedIcon>()?.names();
    names.iter().find_map(|name| {
        let lookup = freedesktop_icons::lookup(name)
            .with_size(SIDE as u16)
            .with_cache();
        match theme {
            Some(theme) => lookup.with_theme(theme).find(),
            None => lookup.find(),
        }
    })
}

fn icon_png(file: &std::path::Path) -> Option<Vec<u8>> {
    use gdk_pixbuf::{Colorspace, Pixbuf};
    let icon = Pixbuf::from_file_at_scale(file, SIDE, SIDE, true).ok()?;
    let (w, h) = (icon.width(), icon.height());
    if !(1..=SIDE).contains(&w) || !(1..=SIDE).contains(&h) {
        return None;
    }
    let square = Pixbuf::new(Colorspace::Rgb, true, 8, SIDE, SIDE)?;
    square.fill(0);
    icon.copy_area(0, 0, w, h, &square, (SIDE - w) / 2, (SIDE - h) / 2);
    square.save_to_bufferv("png", &[]).ok()
}

impl System for Desktop {
    type Item = (Option<gio::Icon>, Option<String>);
    fn programs() -> Result<Vec<Found<Self::Item>>, String> {
        let theme = crate::capture::linux::kde()
            .then(|| read("kreadconfig6", &["--group", "Icons", "--key", "Theme"]))
            .flatten()
            .filter(|s| !s.is_empty())
            .or_else(freedesktop_icons::default_theme_gtk);
        Ok(AppInfo::all()
            .into_iter()
            .filter(|app| app.should_show())
            .filter_map(|app| {
                Some(Found {
                    app: app.id()?.to_string(),
                    name: app.display_name().to_string(),
                    item: (app.icon(), theme.clone()),
                })
            })
            .collect())
    }
    fn icon((icon, theme): &Self::Item) -> Option<Vec<u8>> {
        icon_png(&themed(icon.as_ref()?, theme.as_deref())?)
    }
    fn browser() -> Option<String> {
        Some(AppInfo::default_for_uri_scheme("https")?.id()?.to_string())
    }
    fn place(place: &str) -> Option<PathBuf> {
        use glib::UserDirectory as Dir;
        glib::user_special_dir(match place {
            "desktop" => Dir::Desktop,
            "downloads" => Dir::Downloads,
            "pictures" => Dir::Pictures,
            "videos" => Dir::Videos,
            "documents" => Dir::Documents,
            "music" => Dir::Music,
            _ => return None,
        })
    }
    fn file(target: Target<'_>) -> Option<OsString> {
        match target {
            // The value stays a desktop entry ID. No path from the viewer
            // is passed to a shell or treated as an executable.
            Target::Program(id) => Some(format!("app:{id}").into()),
            Target::Web(site) if super::open::web(site).is_ok() => Some(site.into()),
            Target::Web(_) => None,
            Target::Folder(path) => Some(gio::File::for_path(path).uri().as_str().into()),
        }
    }
    fn open(file: &OsStr) -> bool {
        let Some(uri) = file.to_str() else {
            return false;
        };
        if let Some(id) = uri.strip_prefix("app:") {
            return AppInfo::all()
                .into_iter()
                .find(|app| app.should_show() && app.id().as_deref() == Some(id))
                .is_some_and(|app| app.launch(&[], AppLaunchContext::NONE).is_ok());
        }
        AppInfo::launch_default_for_uri(uri, AppLaunchContext::NONE).is_ok()
    }
}

#[derive(Clone)]
struct KeyboardTarget {
    host: Arc<Host>,
    session: SharedSession,
    grant: Arc<parking_lot::Mutex<Option<portal::Shortcuts>>>,
}

fn permitted(host: &Host) -> bool {
    let access = host.permissions();
    access.input && access.deck
}

impl Keyboard for KeyboardTarget {
    fn blocked(&self) -> Option<super::source::Words> {
        if !permitted(&self.host) {
            return Some(super::source::say(
                "Enable touch, mouse and keyboard in Settings to use shortcuts.",
            ));
        }
        if let Some(ask) = self.grant.lock().as_ref() {
            if !ask.ended()
                && ask.target().is_none()
                && self.session.lock().deck_without_screen() == Some(ask.session)
            {
                return Some(super::source::say(
                    "Allow keyboard access on the computer, then press again.",
                ));
            }
        }
        None
    }

    fn press(&mut self, keys: &Keys) -> bool {
        let mods: Vec<_> = keys
            .mods
            .iter()
            .map(|m| match m {
                Mod::Ctrl => 29,
                Mod::Shift => 42,
                Mod::Alt => 56,
                Mod::Cmd => 125,
            })
            .collect();
        let named = match keys.key.as_str() {
            "enter" => Some(28),
            "esc" => Some(1),
            "tab" => Some(15),
            "space" => Some(57),
            "backspace" => Some(14),
            "delete" => Some(111),
            "insert" => Some(110),
            "home" => Some(102),
            "end" => Some(107),
            "page_up" => Some(104),
            "page_down" => Some(109),
            "left" => Some(105),
            "right" => Some(106),
            "up" => Some(103),
            "down" => Some(108),
            "print" => Some(99),
            "pause" => Some(119),
            _ => keys.function().map(|n| {
                u16::from(n)
                    + match n {
                        1..=10 => 58,
                        11..=12 => 76,
                        _ => 170,
                    }
            }),
        };
        let symbol = match keys.key.as_str() {
            "plus" => Some('+'),
            "minus" => Some('-'),
            _ => keys.character().map(|c| c.to_ascii_lowercase()),
        };
        if !permitted(&self.host) || crate::input::linux::locked() {
            return false;
        }
        let id = {
            let session = self.session.lock();
            if session.deck_session().is_none() {
                return false;
            }
            session.deck_without_screen()
        };
        let mut grant = self.grant.lock();
        if let Some(id) = id.filter(|_| linux::wayland()) {
            if let Some(ask) = grant
                .as_ref()
                .filter(|ask| ask.session == id && !ask.ended())
            {
                return ask
                    .target()
                    .is_some_and(|target| target.shortcut(&mods, named, symbol));
            }
            let (host, session) = (self.host.clone(), self.session.clone());
            *grant = portal::Shortcuts::ask(id, move || {
                permitted(&host)
                    && session.lock().deck_without_screen() == Some(id)
                    && !crate::input::linux::locked()
            })
            .ok();
            return false;
        }
        *grant = None;
        drop(grant);
        self.host.input.shortcut(&mods, named, symbol)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deck::sound::Levels;
    use crate::deck::source::Part;
    use std::{cell::Cell, rc::Rc};

    /// Speakers and a microphone that are only here.
    struct Fake {
        levels: Levels,
        changes: usize,
    }

    impl Card for Fake {
        fn levels(&mut self) -> Levels {
            self.levels
        }
        fn set_volume(&mut self, percent: u8) -> bool {
            self.changes += 1;
            self.levels.sound.as_mut().unwrap().0 = percent;
            true
        }
        fn mute(&mut self, muted: bool) -> bool {
            self.changes += 1;
            self.levels.sound.as_mut().unwrap().1 = muted;
            true
        }
        fn mute_mic(&mut self, muted: bool) -> bool {
            self.changes += 1;
            self.levels.mic_muted = Some(muted);
            true
        }
        fn keeps_off(&mut self) -> bool {
            false
        }
    }

    fn sound_action(what: &str) -> Do {
        Do::new("sound", what, Value::Null)
    }

    #[test]
    fn without_pactl_the_sound_is_unavailable_and_unchanged() {
        let works = Rc::new(Cell::new(false));
        let asked = Rc::clone(&works);
        let card = Fake {
            levels: Levels {
                sound: Some((40, false)),
                mic_muted: Some(false),
                ..Levels::default()
            },
            changes: 0,
        };
        let mut sound = Pulsed::new(Sound::new(card), move || asked.get());
        let unavailable = Now::new(Look::Gone, say("Unavailable"));
        let press = |sound: &mut Pulsed<Fake, _>, what: &str, part| {
            sound.press(&sound_action(what), &Press::on(part))
        };
        sound.refresh();
        for what in ["volume", "mute", "microphone"] {
            assert_eq!(sound.face(&sound_action(what)).now, unavailable, "{what}");
            let pressed = press(&mut sound, what, Part::Middle);
            assert_eq!(pressed, Err(say("Unavailable")), "{what}");
        }
        let offers = sound.offers().remove(0).offers;
        assert_eq!(offers.len(), 3);
        assert!(offers.iter().all(|offer| offer.face.now == unavailable));
        assert_eq!(sound.sound.card.changes, 0);
        // A button of a later version stays one.
        let later = sound.face(&sound_action("balance")).now;
        assert_eq!(later.says, Some(say("This version can't do that.")));

        works.set(true);
        sound.refresh();
        let volume = sound.face(&sound_action("volume")).now;
        assert_eq!((volume.look, volume.level), (Look::Plain, Some(40)));
        assert_eq!(press(&mut sound, "volume", Part::More), Ok(()));
        assert_eq!(sound.sound.card.levels.sound, Some((45, false)));
        // Gone between the last look and the press.
        works.set(false);
        let pressed = press(&mut sound, "microphone", Part::Middle);
        assert_eq!(pressed, Err(say("Unavailable")));
        assert_eq!(sound.sound.card.changes, 1);
    }

    #[test]
    fn only_a_pactl_that_lists_json_is_used() {
        assert!(lists_devices(Ran::Out("[]\n".into())));
        assert!(lists_devices(Ran::Out(
            r#"[{"index":0,"name":"auto_null"}]"#.into()
        )));
        for ran in [
            Ran::Missing,
            Ran::Failed("pactl: invalid option -- 'f'\n".into()),
            Ran::Failed("Connection failure: Connection refused\n".into()),
            Ran::Out("Sink #0\n\tState: RUNNING\n".into()),
            Ran::Out("{}".into()),
        ] {
            assert!(!lists_devices(ran.clone()), "{ran:?}");
        }
    }

    #[test]
    fn desktop_file_icons_are_square_and_executable_urls_are_rejected() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/icon_256.png");
        let icon: gio::Icon = gio::FileIcon::new(&gio::File::for_path(&path)).upcast();
        let bytes = Desktop::icon(&(Some(icon), None)).unwrap();
        let decode = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        assert_eq!((decode.info().width, decode.info().height), (128, 128));
        assert!(Desktop::file(Target::Web("file:///bin/false")).is_none());
        assert_eq!(
            Desktop::file(Target::Program("browser.desktop")).unwrap(),
            "app:browser.desktop"
        );
    }

    #[test]
    #[ignore = "requires an isolated PulseAudio null sink"]
    fn deck_changes_only_the_test_sink() {
        assert_eq!(std::env::var("ETERNAL_TEST_AUDIO").as_deref(), Ok("null"));
        fn wait_for_change(mut check: impl FnMut() -> bool) {
            use std::time::{Duration, Instant};
            let until = Instant::now() + Duration::from_secs(2);
            while !check() {
                assert!(
                    Instant::now() < until,
                    "audio server did not apply the change"
                );
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        let mut output = Pulse;
        let side = Side::Output;
        let id = output.used(side).unwrap();
        assert_eq!(find(id, side).unwrap()["name"], "auto_null");
        let start = output.volume(id, side).unwrap();
        let muted = output.muted(id, side).unwrap();
        assert!(output.set_volume(id, side, 0.36));
        wait_for_change(|| (output.volume(id, side).unwrap() - 0.36).abs() < 0.01);
        assert!(output.set_muted(id, side, !muted));
        wait_for_change(|| output.muted(id, side) == Some(!muted));
        assert!(output.set_muted(id, side, muted));
        assert!(output.set_volume(id, side, start));
        wait_for_change(|| {
            output.muted(id, side) == Some(muted)
                && (output.volume(id, side).unwrap() - start).abs() < 0.01
        });
    }
}
