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
    /// The graphics card it runs on.
    pub runs_on: Option<String>,
    /// What Windows says to every change of the firewall.
    pub refuses: Option<Refused>,
    /// A second screen started now shows a picture.
    pub starts: Says,
    /// The iPad's picture stands still now.
    pub freezes: Says,
    /// The iPad stays black, though every picture reaches it.
    pub dark: Says,
    /// Windows is this slow, or unable, to say what its firewall does.
    pub reads: Option<Duration>,
    /// The next setting that goes back to a limit of 20 Mbps is refused.
    pub sticks_once: bool,
    /// Why a second screen that doesn't start failed.
    pub fails_with: Option<&'static str>,
    /// The iPad leaves once this is so.
    pub leaves: Option<Says>,
    /// Something moves on the PC's screen.
    pub moves: bool,
    /// Apple Devices is installed this long after the Store opened, and
    /// answers this long after it was opened.
    pub installs: Option<Duration>,
    pub opens: Option<Duration>,
    /// Time stands still: whatever waits goes on waiting.
    pub held: bool,
    /// It does so from the first change on, which is then truly halfway.
    pub holds: bool,
    /// A change doesn't come back while this is set.
    pub busy: bool,
    /// The size the second screen has, which only a start gives it.
    pub size_on: Option<(u32, u32)>,
    /// A restart begins this much later. Until then everything is as before.
    pub slow: Duration,
    /// What the first look at the cables finds after the stream has started:
    /// how many iPads, and whether Apple's service answers. It comes this long
    /// after it.
    pub on_cable: Option<(Duration, usize, bool)>,
    /// The graphics card has no HEVC, so the video stays H.264.
    pub no_hevc: bool,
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
    /// The stream, and the second screen `again`.
    Restart {
        again: bool,
    },
    Cables(usize, bool),
    /// Streaming was turned on.
    On,
}

/// This PC and its iPad with nothing wrong: second screen, over Wi-Fi.
pub fn healthy() -> Facts {
    Facts {
        stream: Stream::On,
        starts: 1,
        port: None,
        online: true,
        firewall: Firewall::Open,
        mismatch: None,
        ipad: Some(Ipad {
            usb: false,
            motion: Some(Motion {
                ipad: 1,
                reports: 20,
                stream: 1,
                start: Some(1),
                sent: 600,
                arrived: 600,
                decoding: true,
            }),
            link: Some((10_000, 0, 0, 60)),
            decodes_hevc: true,
        }),
        mode: Mode::Second,
        apple_service: false,
        apple_devices: false,
        cabled: 0,
        reachable: 0,
        cable_looks: 1,
        second: Second {
            status: VddStatus::Active,
            proven: Some(1),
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
        used_bps: 20_000_000,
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
            runs_on: Some("Test graphics".into()),
            refuses: None,
            starts: Box::new(|_| true),
            freezes: Box::new(|_| false),
            dark: Box::new(|_| false),
            reads: Some(Duration::from_millis(300)),
            sticks_once: false,
            fails_with: None,
            leaves: None,
            moves: true,
            installs: Some(Duration::from_secs(90)),
            opens: Some(Duration::from_secs(4)),
            held: false,
            holds: false,
            busy: false,
            size_on: None,
            slow: Duration::ZERO,
            on_cable: None,
            no_hevc: false,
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
        let looks = |(_, due): &(Duration, Due)| matches!(due, Due::Cables(..));
        if !self.due.iter().any(looks) {
            self.facts.cable_looks += 1;
        }
        if self
            .leaves
            .as_ref()
            .is_some_and(|leaves| leaves(&self.facts))
        {
            self.facts.ipad = None;
        }
        let frozen = (self.freezes)(&self.facts);
        let dark = (self.dark)(&self.facts);
        // The iPad reports twice a second.
        let reports = (self.now.as_millis() / 500 - (self.now - time).as_millis() / 500) as u32;
        let pictures = if self.moves {
            (time.as_millis() * 60 / 1000) as u32
        } else {
            0
        };
        if let Some(ipad) = &mut self.facts.ipad {
            if let Some(motion) = &mut ipad.motion {
                motion.sent += u64::from(pictures);
                motion.reports += reports;
                if reports > 0 {
                    motion.decoding = self.moves && !frozen && !dark;
                    if !frozen {
                        motion.arrived = motion.arrived.max(1).max(motion.sent as u32);
                    }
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
                    second.proven = starts.then_some(self.facts.starts);
                    second.failure = self.fails_with.filter(|_| !starts);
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
                Due::Restart { again } => self.restart(again),
                Due::On => {
                    self.facts.stream = Stream::On;
                    self.facts.starts += 1;
                }
                Due::Cables(cabled, answers) => {
                    self.facts.cable_looks += 1;
                    self.facts.cabled = cabled;
                    self.facts.apple_service = answers;
                    self.facts.reachable = if answers { cabled } else { 0 };
                }
            }
        }
    }

    fn later(&mut self, time: Duration, due: Due) {
        self.due.push((self.now + time, due));
    }

    /// The stream begins again, with counts of its own. A second screen that
    /// failed stays off unless it is tried `again`.
    fn restart(&mut self, again: bool) {
        self.facts.starts += 1;
        if let Some(motion) = self
            .facts
            .ipad
            .as_mut()
            .and_then(|ipad| ipad.motion.as_mut())
        {
            *motion = Motion {
                stream: motion.stream + 1,
                start: Some(self.facts.starts),
                sent: 0,
                arrived: 0,
                decoding: false,
                ..*motion
            };
        }
        self.facts.encoder = match &self.facts.encoder_choice {
            Some(name) => name.clone(),
            None if self.facts.prefers_hevc && !self.no_hevc => "hevc_nvenc".into(),
            None => "h264_nvenc".into(),
        };
        let failed = matches!(
            self.facts.second.status,
            VddStatus::Failed | VddStatus::TaskFailed
        );
        if self.facts.mode == Mode::Second && self.facts.ipad.is_some() && (again || !failed) {
            self.facts.second.failure = None;
            self.facts.second.status = VddStatus::Attaching;
            self.facts.second.proven = None;
            self.size_on = self.facts.second.size;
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

    fn card(&mut self) -> Option<String> {
        self.0.lock().runs_on.clone()
    }

    fn act(&mut self, act: Act) {
        let mut world = self.0.lock();
        world.acts.push(act);
        match act {
            Act::ReadFirewall => {
                let now = std::mem::replace(&mut world.facts.firewall, Firewall::Unknown);
                if let Some(time) = world.reads {
                    world.later(time, Due::Firewall(now));
                }
            }
            Act::RestartStream | Act::StartSecondScreen => {
                let again = act == Act::StartSecondScreen;
                let slow = world.slow;
                if slow.is_zero() {
                    world.restart(again);
                } else {
                    world.later(slow, Due::Restart { again });
                }
            }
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
        let mut world = loop {
            let world = self.0.lock();
            if !world.busy {
                break world;
            }
            drop(world);
            std::thread::sleep(Duration::from_millis(2));
        };
        world.held |= world.holds;
        if let (Setting::Firewall { .. }, Some(refused)) = (setting, world.refuses) {
            return Err(refused);
        }
        if *setting == Setting::Bitrate(20_000_000) && std::mem::take(&mut world.sticks_once) {
            return Err(Refused::Failed);
        }
        world.set.push(setting.clone());
        if let Setting::Streaming(on) = setting {
            world.due.retain(|(_, due)| *due != Due::On);
            if *on {
                world.later(Duration::from_millis(300), Due::On);
                if let Some((after, cabled, answers)) = world.on_cable {
                    world.later(after, Due::Cables(cabled, answers));
                }
            } else {
                world.facts.stream = Stream::Off;
            }
        }
        let hevc = !world.no_hevc;
        let facts = &mut world.facts;
        match setting {
            Setting::Streaming(_) => {}
            Setting::Fps(fps) => facts.target_fps = *fps,
            Setting::Bitrate(bps) => {
                facts.bitrate_bps = *bps;
                facts.used_bps = facts.used_bps.min(*bps);
            }
            // Used from the stream's next start on.
            Setting::Encoder(name) => facts.encoder_choice.clone_from(name),
            Setting::Hevc(on) => {
                facts.prefers_hevc = *on;
                if hevc {
                    facts.encoder = if *on { "hevc_nvenc" } else { "h264_nvenc" }.into();
                }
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
