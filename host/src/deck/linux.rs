//! Only a desktop started with Deck permission gets these sources. Desktop
//! entries are launched by GIO, never interpreted as command lines here.
use super::{
    keys::{Keyboard, Keys, Mod, Shortcuts},
    music::{Music, Order, Player, Playing},
    open::{Open, Program, Shell, Target},
    sound::Sound,
    speakers::{self, Device, Hal, Side, Speakers},
    Computer, Deck, Ready,
};
use crate::{capture::linux::portal::Remote, input::linux::Target as KeyboardTarget};
use gio::{glib, prelude::*, AppInfo, AppLaunchContext};
use serde_json::Value;
use std::{
    path::PathBuf,
    process::Command,
    sync::{Arc, Weak},
};

impl Deck {
    pub(crate) fn on_linux(remote: Option<Weak<Remote>>, input: bool) -> Self {
        let deck = Self::with(move || {
            let pc = Computer::new(ready)
                .with("sound", || Sound::new(Speakers::noting(Pulse)))
                .with("music", || Music::new(Media))
                .with("open", || Open::new(Desktop::default()));
            if input {
                let remote = remote.clone();
                pc.with("keys", move || {
                    Shortcuts(KeyboardTarget::open(remote).unwrap_or(KeyboardTarget::None))
                })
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

#[derive(Default)]
struct Desktop(Option<Arc<Vec<Program>>>);
impl Shell for Desktop {
    fn programs(&mut self) -> (Arc<Vec<Program>>, bool) {
        let programs = self.0.get_or_insert_with(|| {
            let mut apps: Vec<_> = AppInfo::all()
                .into_iter()
                .filter(|app| app.should_show())
                .filter_map(|app| {
                    Some(Program {
                        app: app.id()?.to_string(),
                        name: app.display_name().to_string(),
                        icon: None,
                    })
                })
                .collect();
            apps.sort_by(|a, b| a.name.cmp(&b.name));
            Arc::new(apps)
        });
        (programs.clone(), false)
    }
    fn look_again(&mut self) {
        self.0 = None
    }
    fn browser(&mut self) -> Option<String> {
        Some(AppInfo::default_for_uri_scheme("https")?.id()?.to_string())
    }
    fn place(&self, place: &str) -> Option<PathBuf> {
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
    fn open(&mut self, target: Target<'_>) -> bool {
        let uri = match target {
            Target::Program(id) => {
                return AppInfo::all()
                    .into_iter()
                    .find(|app| app.should_show() && app.id().as_deref() == Some(id))
                    .is_some_and(|app| app.launch(&[], AppLaunchContext::NONE).is_ok())
            }
            Target::Web(site) if super::open::web(site).is_ok() => site.to_owned(),
            Target::Web(_) => return false,
            Target::Folder(path) => gio::File::for_path(path).uri().to_string(),
        };
        AppInfo::launch_default_for_uri(&uri, AppLaunchContext::NONE).is_ok()
    }
}

impl Keyboard for KeyboardTarget {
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
            _ => keys.function().map(|n| {
                u16::from(n)
                    + match n {
                        1..=10 => 58,
                        11..=12 => 76,
                        _ => 170,
                    }
            }),
        };
        self.shortcut(
            &mods,
            named,
            keys.character().map(|c| c.to_ascii_lowercase()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires an isolated PulseAudio null sink"]
    fn deck_changes_only_the_test_sink() {
        assert_eq!(std::env::var("ETERNAL_TEST_AUDIO").as_deref(), Ok("null"));
        let mut output = Pulse;
        let side = Side::Output;
        let id = output.used(side).unwrap();
        assert_eq!(find(id, side).unwrap()["name"], "auto_null");
        let start = output.volume(id, side).unwrap();
        let muted = output.muted(id, side).unwrap();
        assert!(output.set_volume(id, side, 0.36));
        assert!((output.volume(id, side).unwrap() - 0.36).abs() < 0.01);
        assert!(output.set_muted(id, side, !muted));
        assert_eq!(output.muted(id, side), Some(!muted));
        assert!(output.set_muted(id, side, muted));
        assert!(output.set_volume(id, side, start));
    }
}
