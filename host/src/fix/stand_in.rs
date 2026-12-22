//! A PC in memory with a clock of its own, for tests: a wait of a minute
//! takes no time, and Windows says and does what the test wants.

use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use super::{Act, Card, Facts, Firewall, Ipad, Mode, Motion, Pc, Refused, Second, Setting, Stream};
use crate::control::VddStatus;
use crate::vdd::VddTaskHealth;
use crate::vdd_device::DeviceState;

type Says = Box<dyn Fn(&Facts) -> bool + Send>;

pub struct World {
    pub now: Duration,
    pub facts: Facts,
    pub driver: Option<DeviceState>,
    pub card: Option<Card>,
    /// What Windows says to every change of the firewall.
    pub refuses: Option<Refused>,
    /// A second screen started now shows a picture.
    pub starts: Says,
    /// The iPad's picture stands still now.
    pub freezes: Says,
    /// Something moves on the PC's screen.
    pub moves: bool,
    /// Apple Devices is installed this long after the Store opened, and
    /// answers this long after it was opened.
    pub installs: Option<Duration>,
    pub opens: Option<Duration>,
    /// Time stands still: whatever waits goes on waiting.
    pub held: bool,
    /// The next look fails as a bug would.
    pub panics: bool,
    pub acts: Vec<Act>,
    pub set: Vec<Setting>,
    pub saved: Vec<Setting>,
    /// The window's end, as [`super::ThisPc`] has it.
    pub keep: Option<std::sync::mpsc::Sender<Setting>>,
    due: Vec<(Duration, Due)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Due {
    SecondScreen,
    Installed,
    Opened,
    Firewall(Firewall),
}

/// This PC and its iPad with nothing wrong: second screen, over Wi-Fi.
pub fn healthy() -> Facts {
    Facts {
        stream: Stream::On,
        port: None,
        online: true,
        firewall: Firewall::Open,
        mismatch: None,
        ipad: Some(Ipad {
            usb: false,
            motion: Some(Motion {
                stream: 1,
                sent: 600,
                shown: 600,
            }),
            link: Some((10_000, 0, 0, 60)),
            decodes_hevc: true,
        }),
        mode: Mode::Second,
        apple_service: false,
        apple_devices: false,
        cabled: 0,
        reachable: 0,
        cabled_ipads: 0,
        second: Second {
            status: VddStatus::Active,
            proven: true,
            tasks: VddTaskHealth::Ok,
            problem: None,
            failure: None,
            unsupported: false,
            size: Some((2732, 2048)),
            smaller: vec![(2048, 1536), (1366, 1024)],
        },
        block: None,
        target_fps: 60,
        bitrate_bps: 20_000_000,
        encoder: "h264_nvenc".into(),
        encoder_choice: None,
        prefers_hevc: false,
    }
}

impl World {
    pub fn new(facts: Facts) -> Self {
        Self {
            now: Duration::ZERO,
            facts,
            driver: Some(DeviceState::Problem(22)),
            card: None,
            refuses: None,
            starts: Box::new(|_| true),
            freezes: Box::new(|_| false),
            moves: true,
            installs: Some(Duration::from_secs(90)),
            opens: Some(Duration::from_secs(4)),
            held: false,
            panics: false,
            acts: Vec::new(),
            set: Vec::new(),
            saved: Vec::new(),
            keep: None,
            due: Vec::new(),
        }
    }

    fn pass(&mut self, time: Duration) {
        self.now += time;
        let frozen = (self.freezes)(&self.facts);
        let pictures = if self.moves {
            (time.as_millis() * 60 / 1000) as u32
        } else {
            0
        };
        if let Some(ipad) = &mut self.facts.ipad {
            if let Some(motion) = &mut ipad.motion {
                motion.sent += u64::from(pictures);
                if !frozen {
                    motion.shown += pictures.max(u32::from(motion.shown == 0));
                }
            }
            if let Some(link) = &mut ipad.link {
                link.0 += pictures * 20;
            }
        }
        let (due, later) = std::mem::take(&mut self.due)
            .into_iter()
            .partition(|(at, _)| *at <= self.now);
        self.due = later;
        for (_, due) in due {
            match due {
                Due::SecondScreen => {
                    let starts = (self.starts)(&self.facts);
                    let second = &mut self.facts.second;
                    second.proven = starts;
                    second.status = if starts {
                        VddStatus::Active
                    } else {
                        VddStatus::Failed
                    };
                }
                Due::Installed => self.facts.apple_devices = true,
                Due::Opened => {
                    self.facts.apple_service = true;
                    self.facts.reachable = self.facts.cabled;
                }
                Due::Firewall(firewall) => self.facts.firewall = firewall,
            }
        }
    }

    fn later(&mut self, time: Duration, due: Due) {
        self.due.push((self.now + time, due));
    }

    /// The stream begins again, with counts of its own.
    fn restart(&mut self) {
        if let Some(motion) = self
            .facts
            .ipad
            .as_mut()
            .and_then(|ipad| ipad.motion.as_mut())
        {
            *motion = Motion {
                stream: motion.stream + 1,
                sent: 0,
                shown: 0,
            };
        }
        if self.facts.mode == Mode::Second && self.facts.ipad.is_some() {
            self.facts.second.status = VddStatus::Attaching;
            self.facts.second.proven = false;
            self.later(Duration::from_secs(3), Due::SecondScreen);
        }
    }
}

/// The world as [`Pc`]; the test keeps its own handle to it.
#[derive(Clone)]
pub struct StandIn(pub Arc<Mutex<World>>);

impl StandIn {
    pub fn new(facts: Facts) -> Self {
        Self(Arc::new(Mutex::new(World::new(facts))))
    }

    /// Time goes on by hand while it is [`World::held`].
    pub fn pass(&self, time: Duration) {
        self.0.lock().pass(time);
    }

    pub fn boxed(&self) -> Box<dyn Pc> {
        Box::new(self.clone())
    }
}

impl Pc for StandIn {
    fn now(&self) -> Duration {
        self.0.lock().now
    }

    fn sleep(&mut self, time: Duration) {
        let held = {
            let mut world = self.0.lock();
            if !world.held {
                world.pass(time);
            }
            world.held
        };
        if held {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn look(&mut self) -> Facts {
        let world = self.0.lock();
        let (facts, panics) = (world.facts.clone(), world.panics);
        drop(world);
        assert!(!panics, "the test wants this look to fail");
        facts
    }

    fn driver(&mut self) -> Option<DeviceState> {
        self.0.lock().driver
    }

    fn other_card(&mut self) -> Option<Card> {
        self.0.lock().card.clone()
    }

    fn act(&mut self, act: Act) {
        let mut world = self.0.lock();
        world.acts.push(act);
        match act {
            Act::ReadFirewall => {
                let now = std::mem::replace(&mut world.facts.firewall, Firewall::Unknown);
                world.later(Duration::from_millis(300), Due::Firewall(now));
            }
            Act::RestartStream => world.restart(),
            Act::OpenStore => {
                if let Some(time) = world.installs {
                    world.later(time, Due::Installed);
                }
            }
            Act::OpenAppleDevices => {
                if let Some(time) = world.opens {
                    world.later(time, Due::Opened);
                }
            }
        }
    }

    fn set(&mut self, setting: &Setting) -> Result<(), Refused> {
        let mut world = self.0.lock();
        if let (Setting::Firewall { .. }, Some(refused)) = (setting, world.refuses) {
            return Err(refused);
        }
        world.set.push(setting.clone());
        let facts = &mut world.facts;
        match setting {
            Setting::Streaming(on) => facts.stream = if *on { Stream::On } else { Stream::Off },
            Setting::Fps(fps) => facts.target_fps = *fps,
            Setting::Bitrate(bps) => facts.bitrate_bps = *bps,
            Setting::Encoder(name) => {
                facts.encoder_choice.clone_from(name);
                facts.encoder = name.clone().unwrap_or("h264_nvenc".into());
            }
            Setting::Hevc(on) => {
                facts.prefers_hevc = *on;
                facts.encoder = if *on { "hevc_nvenc" } else { "h264_nvenc" }.into();
            }
            Setting::Size(size) => facts.second.size = Some(*size),
            Setting::Firewall { port, open } => {
                facts.firewall = if *open {
                    Firewall::Open
                } else {
                    Firewall::BlocksApp(*port)
                }
            }
        }
        Ok(())
    }

    fn save(&mut self, setting: &Setting) {
        let mut world = self.0.lock();
        world.saved.push(setting.clone());
        if let Some(keep) = &world.keep {
            let _ = keep.send(setting.clone());
        }
    }
}
