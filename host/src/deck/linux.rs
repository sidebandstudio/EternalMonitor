//! Only a desktop started with Deck permission gets these sources. Desktop
//! entries are launched by GIO, never interpreted as command lines here.
use super::{
    explorer::{Explorer, Found, System},
    keys::{Keyboard, Keys, Mod, Shortcuts},
    music::{Music, Order, Player, Playing},
    open::{Open, Target},
    sound::Sound,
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
                .with("sound", || Sound::new(Speakers::noting(Pulse)))
                .with("music", || Music::new(Media))
                .with("open", || Open::new(Explorer::<Desktop>::new()));
            if host.options.input {
                let keyboard = KeyboardTarget {
                    host: host.clone(),
                    session: session.clone(),
                    grant: None,
                };
                pc.with("keys", move || Shortcuts(keyboard))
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
        ("application", "com.sidebandstudio.eternalmonitor"),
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
            "EternalMonitor OBS connection",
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

fn read(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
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

struct Media;
impl Player for Media {
    fn playing(&mut self) -> Option<Playing> {
        let data = read(
            "playerctl",
            &["metadata", "--format", "{{status}}\n{{title}}\n{{artist}}"],
        )?;
        let mut fields = data.lines();
        Some(Playing {
            plays: fields.next()? == "Playing",
            title: fields.next().unwrap_or_default().into(),
            artist: fields.next().unwrap_or_default().into(),
            cover: None,
        })
    }
    fn order(&mut self, order: Order) -> Option<bool> {
        let verb = match order {
            Order::PlayOrPause => "play-pause",
            Order::Next => "next",
            Order::Back => "previous",
        };
        Some(read("playerctl", &[verb]).is_some())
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

struct KeyboardTarget {
    host: Arc<Host>,
    session: SharedSession,
    grant: Option<portal::Shortcuts>,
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
        if let Some(ask) = &self.grant {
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
        if let Some(id) = id.filter(|_| linux::wayland()) {
            if let Some(ask) = self
                .grant
                .as_ref()
                .filter(|ask| ask.session == id && !ask.ended())
            {
                return ask
                    .target()
                    .is_some_and(|target| target.shortcut(&mods, named, symbol));
            }
            let (host, session) = (self.host.clone(), self.session.clone());
            self.grant = portal::Shortcuts::ask(id, move || {
                permitted(&host)
                    && session.lock().deck_without_screen() == Some(id)
                    && !crate::input::linux::locked()
            })
            .ok();
            return false;
        }
        self.grant = None;
        self.host.input.shortcut(&mods, named, symbol)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
