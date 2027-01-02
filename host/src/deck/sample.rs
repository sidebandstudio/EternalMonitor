//! A computer that is always the same, for pictures and tests of the window.
//! Nothing on it plays, opens or presses anything real.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::keys::{Keyboard, Keys, Shortcuts};
use super::music::{Music, Order, Player, Playing};
use super::obs::{Scene, Seen, Stage};
use super::open::{Open, Program, Shell, Target};
use super::pencil::{self, Pencil};
use super::sound::{Card, DefaultMic, Levels, Sound};
use super::source::Picture;
use super::{Computer, Ready};

pub(super) fn computer() -> Computer {
    let loud = Levels {
        sound: Some((60, false)),
        fixed: false,
        mic_muted: Some(false),
        mic_fixed: false,
        default_mic: DefaultMic::On,
    };
    Computer::new(Ready::default)
        .with("sound", move || Sound::new(Still(loud)))
        .with("music", || Music::new(Still(true)))
        .with("open", || Open::new(Still(())))
        .with("keys", || Shortcuts(Still(())))
        .with(pencil::BY, || Pencil(Still(())))
}

pub(super) fn obs() -> Seen {
    let scene = |name: &str| Scene {
        id: None,
        name: name.into(),
    };
    Seen {
        stage: Stage::Connected,
        scenes: vec![scene("Talking"), scene("Game"), scene("Break")],
        on_air: "Talking".into(),
        replay: Some(false),
        inputs: vec![("Mic/Aux".into(), false)],
        ..Seen::default()
    }
}

struct Still<T>(T);

impl Card for Still<Levels> {
    fn levels(&mut self) -> Levels {
        self.0
    }
    fn set_volume(&mut self, percent: u8) -> bool {
        self.0.sound = Some((percent, false));
        true
    }
    fn mute(&mut self, muted: bool) -> bool {
        self.0.sound = self.0.sound.map(|(percent, _)| (percent, muted));
        true
    }
    fn mute_mic(&mut self, muted: bool) -> bool {
        self.0.mic_muted = Some(muted);
        self.0.default_mic = if muted {
            DefaultMic::Muted
        } else {
            DefaultMic::On
        };
        true
    }
    fn mute_default_mic(&mut self, muted: bool) -> bool {
        self.mute_mic(muted)
    }
    fn keeps_off(&mut self) -> bool {
        self.0.mic_muted == Some(true)
    }
}

/// A microphone that is off. `stuck`: for good.
pub(super) fn microphone(off: Arc<AtomicBool>, stuck: bool) -> Box<dyn Card> {
    Box::new(Microphone { off, stuck })
}

struct Microphone {
    off: Arc<AtomicBool>,
    stuck: bool,
}

impl Card for Microphone {
    fn levels(&mut self) -> Levels {
        Levels {
            mic_muted: Some(self.keeps_off()),
            ..Levels::default()
        }
    }
    fn set_volume(&mut self, _: u8) -> bool {
        false
    }
    fn mute(&mut self, _: bool) -> bool {
        false
    }
    fn mute_mic(&mut self, muted: bool) -> bool {
        if !self.stuck {
            self.off.store(muted, Ordering::SeqCst);
        }
        !self.stuck
    }
    fn keeps_off(&mut self) -> bool {
        self.off.load(Ordering::SeqCst)
    }
}

impl Player for Still<bool> {
    fn playing(&mut self) -> Option<Playing> {
        Some(Playing {
            title: "Night coast".into(),
            artist: "The Harbour".into(),
            plays: self.0,
            cover: None,
        })
    }
    fn order(&mut self, order: Order) -> Option<bool> {
        self.0 ^= order == Order::PlayOrPause;
        Some(true)
    }
}

/// A round picture in one colour.
fn icon([r, g, b]: [u8; 3]) -> Arc<Picture> {
    let side = 32;
    let pixels = (0..side * side).flat_map(|n| {
        let of = |n: i32| (n * 2 + 1 - side).pow(2);
        let inside = of(n % side) + of(n / side) <= side * side;
        [r, g, b, if inside { 255 } else { 0 }]
    });
    let pixels: Vec<_> = pixels.collect();
    let png = super::png(side as u32, side as u32, &pixels);
    Picture::new(png.expect("it is a small picture"))
}

impl Shell for Still<()> {
    fn programs(&mut self) -> (Arc<Vec<Program>>, bool) {
        let programs = [
            ("Browser", [59, 130, 246]),
            ("Calculator", [100, 116, 139]),
            ("Mail", [99, 102, 241]),
            ("Notes", [234, 179, 8]),
            ("Paint", [236, 72, 153]),
            ("Photos", [20, 184, 166]),
        ];
        let programs = programs.map(|(name, color)| Program {
            app: name.to_lowercase(),
            name: name.into(),
            icon: Some(icon(color)),
        });
        (Arc::new(programs.into()), false)
    }
    fn browser(&mut self) -> Option<String> {
        Some("browser".into())
    }
    fn place(&self, place: &str) -> Option<PathBuf> {
        Some(PathBuf::from("/").join(place))
    }
    fn open(&mut self, target: Target<'_>) -> bool {
        match target {
            Target::Program(app) => self.programs().0.iter().any(|p| p.app == app),
            Target::Folder(path) => path.starts_with("/"),
            Target::Web(address) => address.contains("://"),
        }
    }
}

impl Keyboard for Still<()> {
    fn press(&mut self, _: &Keys) -> bool {
        true
    }
}
