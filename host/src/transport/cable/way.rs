//! Which way an iPad on the cable takes, and what the user hears about it.
//! Knows nothing of Windows: it is told what there is to see, and says what
//! to do.
//!
//! The order: Apple's service, when it answers and lists the iPad. Otherwise
//! our own way. When neither has worked for [`LIMIT`], the window offers
//! Apple Devices, and Wi-Fi is always one click away.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

/// How long an iPad may take, from the moment Windows has set it up.
pub const LIMIT: Duration = Duration::from_secs(15);
/// An iPad that says nothing is locked or asks whether to trust this PC. The
/// clock stands still for that long: nobody looks for an unlocked iPad any
/// longer.
pub const UNLOCKS: Duration = Duration::from_secs(60);
/// Windows usually sets a new iPad up within that time without a word.
const SETS_UP: Duration = Duration::from_secs(5);
/// Apple's service lists an iPad well within that time, or not at all: it
/// takes only those that arrive while it runs.
const SERVICE_LISTS: Duration = Duration::from_secs(6);
/// Apple's service hasn't answered for that long, so it is gone.
const SERVICE_GONE: Duration = Duration::from_secs(5);
/// Apple's driver looks this often whether to show the iPad's second
/// interface, counted from the iPad's arrival.
const DRIVER_LOOKS: Duration = Duration::from_secs(5);
/// A start this soon after a look has the service up before the next one.
const RIGHT_AFTER: Duration = Duration::from_millis(1_200);
/// The second interface has gone by then.
const LETS_GO: Duration = Duration::from_secs(10);
/// Apple's service has been started and lists the iPad by then.
const STARTS: Duration = Duration::from_secs(14);
/// Apple's service ends by then, if it does.
const LEAVES: Duration = Duration::from_secs(5);
/// Windows takes an iPad away and brings it back when its interfaces change.
const COMES_BACK: Duration = Duration::from_secs(3);
/// A connection that lasts this long is there, and the window goes.
const STAYS: Duration = Duration::from_secs(3);
/// Between two tries to open the interface.
const RETRY: Duration = Duration::from_secs(2);
/// Nobody looked for longer than this: the PC slept.
const SLEPT: Duration = Duration::from_secs(10);

/// An iPad on a cable, as Windows has it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Plugged {
    /// Its serial number, which stays in here: no `Debug`.
    pub key: String,
    /// Windows has set it up with Apple's driver.
    pub driver: bool,
    /// Where its second interface is, once Apple's driver shows it.
    pub port: Option<String>,
    /// Since it arrived.
    pub arrived: Option<Duration>,
}

/// Apple's service, as the last look at it was.
#[derive(Clone, Default, PartialEq, Eq)]
pub enum Service {
    #[default]
    Unknown,
    Away,
    /// It answers, and lists these.
    Lists(HashSet<String>),
}

/// What the user asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// Apple Devices is to have the iPads we hold.
    LetGo,
    /// Get Apple Devices from the Microsoft Store, then use it.
    Install,
    /// Use the Apple Devices that is here.
    UseApple,
    /// Close the window; the iPad uses Wi-Fi.
    UseWifi,
    /// Try the cable once more, also after [`Order::UseWifi`].
    TryAgain,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Act {
    /// Hold the event Apple's driver looks for, or let go of it.
    Hold,
    LetGo,
    /// Open the interface at `path`; [`Ways::opened`] says how that went.
    Open {
        key: String,
        path: String,
    },
    Close(String),
    /// Start Apple's service without a window, and stop asking for it.
    StartService,
    LeaveService,
    /// Open Apple Devices, with its window.
    OpenApp,
    /// Get Apple Devices; [`Ways::installed`] says how that went.
    Install,
    StopInstall,
}

/// Why our own way didn't work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The event can't be held.
    Event,
    /// The second interface never came.
    NoInterface,
    /// It came and can't be opened, or not in the way we know.
    Refused,
    /// The iPad says nothing.
    Silent,
    /// The connection ended by itself.
    Ended,
    /// It is turned off for everyone.
    Off,
}

impl Trouble {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Event => "event",
            Self::NoInterface => "no_interface",
            Self::Refused => "refused",
            Self::Silent => "silent",
            Self::Ended => "ended",
            Self::Off => "off",
        }
    }
}

/// Why Apple Devices couldn't be installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotInstalled {
    /// This Windows is too old for it, or has no Store.
    OldWindows,
    NoStore,
    /// Whoever looks after this PC doesn't allow it.
    Blocked,
    Offline,
    NoSpace,
    Other,
}

impl NotInstalled {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OldWindows => "old_windows",
            Self::NoStore => "no_store",
            Self::Blocked => "blocked",
            Self::Offline => "offline",
            Self::NoSpace => "no_space",
            Self::Other => "other",
        }
    }
}

/// How an iPad is reached.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Way {
    #[default]
    None,
    Own,
    Apple,
}

impl Way {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Own => "own",
            Self::Apple => "apple",
        }
    }
}

/// What the user should know now. At most one thing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Say {
    #[default]
    Nothing,
    /// Windows hasn't set the iPad up yet.
    GettingReady,
    /// The iPad says nothing: it is locked, or asks whether to trust this PC.
    Unlock,
    /// The window: it didn't connect, and Apple Devices can do it.
    Sorry,
    Installing,
    NotInstalled(NotInstalled),
    /// Apple's service starts and looks for the iPad.
    Starting,
    /// Apple's service is there, but takes only an iPad that arrives now.
    Replug,
    /// Apple Devices is open and can't see an iPad we hold.
    CantSee,
    /// It gets that iPad as soon as the cable is put in again.
    LetGo,
    /// It didn't connect, and the user chose Wi-Fi.
    Failed,
}

impl Say {
    /// Said in the window rather than on the page behind it.
    pub fn in_window(self) -> bool {
        use Say::*;
        matches!(
            self,
            Sorry | Installing | NotInstalled(_) | Starting | Replug
        )
    }
}

/// Which way an iPad took and how long that was, or why ours failed. For the
/// log and the anonymous diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Told {
    pub way: Way,
    /// Since Windows had it ready.
    pub took: Duration,
    /// What was last in our way, also when another try or way then worked.
    pub trouble: Option<Trouble>,
}

impl Told {
    pub fn trouble(self) -> &'static str {
        self.trouble.map_or("none", Trouble::as_str)
    }
}

struct Ipad {
    way: Way,
    driver: bool,
    port: bool,
    since: Duration,
    /// Since Windows set it up.
    ready_since: Option<Duration>,
    /// Since its second interface is there.
    port_since: Duration,
    way_since: Duration,
    /// How much of [`LIMIT`] is over, and of [`UNLOCKS`].
    spent: Duration,
    silent: Duration,
    trouble: Option<Trouble>,
    opening: bool,
    retry: Duration,
    /// Apple Devices is to have it, once it arrives anew.
    yielded: bool,
    missing: Option<Duration>,
}

impl Ipad {
    fn new(now: Duration) -> Self {
        Self {
            way: Way::None,
            driver: false,
            port: false,
            since: now,
            ready_since: None,
            port_since: now,
            way_since: now,
            spent: Duration::ZERO,
            silent: Duration::ZERO,
            trouble: None,
            opening: false,
            retry: now,
            yielded: false,
            missing: None,
        }
    }

    /// Locked, or waiting for its user to trust this PC, as far as we know.
    fn waits(&self) -> bool {
        self.trouble == Some(Trouble::Silent) && self.silent < UNLOCKS
    }
}

/// Handing over to Apple Devices.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fallback {
    No,
    Sorry,
    Installing,
    NotInstalled(NotInstalled),
    /// Our hold is gone, and the second interface goes with it.
    LettingGo {
        since: Duration,
        again: bool,
    },
    Starting {
        since: Duration,
        again: bool,
    },
    /// The service came and didn't take the iPad. Whether it leaves again.
    Leaving {
        since: Duration,
    },
    App {
        since: Duration,
    },
    Replug,
}

pub struct Ways {
    /// Our own way may be used.
    own: bool,
    last: Duration,
    held: bool,
    ipads: BTreeMap<String, Ipad>,
    service: Service,
    service_since: Duration,
    service_ever: bool,
    fallback: Fallback,
    /// The user chose Wi-Fi: the window doesn't come again.
    wifi: bool,
    told: Told,
}

impl Ways {
    pub fn new(own: bool) -> Self {
        Self {
            own,
            last: Duration::ZERO,
            held: false,
            ipads: BTreeMap::new(),
            service: Service::Unknown,
            service_since: Duration::ZERO,
            service_ever: false,
            fallback: Fallback::No,
            wifi: false,
            told: Told::default(),
        }
    }

    /// One look at the cable and at Apple's service. `now` only grows.
    pub fn look(&mut self, now: Duration, service: Service, plugged: &[Plugged]) -> Vec<Act> {
        let mut acts = Vec::new();
        let mut passed = now.saturating_sub(self.last);
        self.last = now;
        if passed > SLEPT {
            passed = Duration::ZERO;
            self.service_since = now;
            for ipad in self.ipads.values_mut() {
                (ipad.spent, ipad.silent, ipad.port_since) = (passed, passed, now);
            }
        }
        let answers = |service: &Service| matches!(service, Service::Lists(_));
        if answers(&service) != answers(&self.service) || self.service == Service::Unknown {
            self.service_since = now;
        }
        self.service_ever |= answers(&service);
        self.service = service;
        self.see(now, plugged, &mut acts);
        for (key, ipad) in &mut self.ipads {
            if ipad.missing.is_some() {
                continue;
            }
            let listed = matches!(&self.service, Service::Lists(keys) if keys.contains(key));
            if listed {
                if ipad.way == Way::Own || ipad.opening {
                    acts.push(Act::Close(key.clone()));
                }
                if ipad.way != Way::Apple {
                    ipad.way = Way::Apple;
                    ipad.way_since = now;
                    self.told = Told {
                        way: Way::Apple,
                        took: now.saturating_sub(ipad.ready_since.unwrap_or(now)),
                        trouble: ipad.trouble,
                    };
                }
                (ipad.spent, ipad.silent) = (Duration::ZERO, Duration::ZERO);
                (ipad.opening, ipad.yielded, ipad.trouble) = (false, false, None);
            } else if ipad.way == Way::Apple {
                ipad.way = Way::None;
                ipad.ready_since = Some(now);
                ipad.port_since = now;
            }
        }
        self.fall_back(now, plugged, &mut acts);
        self.own_way(now, passed, plugged, &mut acts);
        self.hold(&mut acts);
        acts
    }

    /// Who is on a cable.
    fn see(&mut self, now: Duration, plugged: &[Plugged], acts: &mut Vec<Act>) {
        for seen in plugged {
            let ipad = self
                .ipads
                .entry(seen.key.clone())
                .or_insert_with(|| Ipad::new(now));
            if let Some(since) = ipad.missing.take() {
                if now.saturating_sub(since) > COMES_BACK {
                    *ipad = Ipad::new(now);
                }
                ipad.yielded = false;
                if self.fallback == Fallback::Replug {
                    // Put in again. Apple's service takes it now, or
                    // everything starts from the beginning.
                    self.fallback = Fallback::No;
                    *ipad = Ipad::new(now);
                }
            }
            if seen.driver && !ipad.driver {
                ipad.ready_since = Some(now);
            }
            if seen.port.is_some() && !ipad.port {
                (ipad.port_since, ipad.retry) = (now, now);
            }
            (ipad.driver, ipad.port) = (seen.driver, seen.port.is_some());
        }
        self.ipads.retain(|key, ipad| {
            if plugged.iter().any(|seen| seen.key == *key) {
                return true;
            }
            if ipad.missing.is_none() {
                ipad.missing = Some(now);
                if ipad.way == Way::Own || ipad.opening {
                    acts.push(Act::Close(key.clone()));
                }
                (ipad.way, ipad.opening, ipad.port) = (Way::None, false, false);
            }
            // The driver looks at the event again when the iPad is back, so
            // a quick replug finds it there.
            let since = ipad.missing.unwrap_or(now);
            now.saturating_sub(since) <= LETS_GO
        });
    }

    fn own_way(
        &mut self,
        now: Duration,
        passed: Duration,
        plugged: &[Plugged],
        acts: &mut Vec<Act>,
    ) {
        let handing = self.handing_over();
        let service_for = now.saturating_sub(self.service_since);
        if self.service == Service::Away && self.service_ever && service_for >= SERVICE_GONE {
            for ipad in self.ipads.values_mut() {
                ipad.yielded = false;
            }
        }
        for seen in plugged {
            let Some(ipad) = self.ipads.get_mut(&seen.key) else {
                continue;
            };
            if ipad.way == Way::Own && now.saturating_sub(ipad.way_since) >= LIMIT {
                (ipad.spent, ipad.trouble) = (Duration::ZERO, None);
            }
            if ipad.way != Way::None || ipad.yielded || !ipad.driver {
                continue;
            }
            // Apple's service comes first, and only one of us can have it.
            let free = match self.service {
                Service::Unknown => continue,
                Service::Away => !self.service_ever || service_for >= SERVICE_GONE,
                Service::Lists(_) => {
                    let since = self.service_since.max(ipad.port_since);
                    now.saturating_sub(since) >= SERVICE_LISTS
                }
            };
            if ipad.ready_since == Some(now) {
                // The clock starts here.
            } else if ipad.waits() {
                ipad.silent += passed;
            } else {
                ipad.spent += passed;
            }
            if !self.own {
                ipad.trouble = Some(Trouble::Off);
                continue;
            }
            let Some(path) = &seen.port else {
                if ipad.spent >= LIMIT && ipad.trouble.is_none() {
                    ipad.trouble = Some(Trouble::NoInterface);
                }
                continue;
            };
            if free && !handing && !ipad.opening && now >= ipad.retry {
                ipad.opening = true;
                acts.push(Act::Open {
                    key: seen.key.clone(),
                    path: path.clone(),
                });
            }
        }
        let late = |ipad: &Ipad| {
            ipad.missing.is_none() && ipad.way == Way::None && ipad.spent >= LIMIT && ipad.driver
        };
        match self.fallback {
            Fallback::No if !self.wifi && self.ipads.values().any(late) => {
                self.fallback = Fallback::Sorry;
                let trouble = self.ipads.values().filter(|ipad| late(ipad));
                self.told = Told {
                    way: Way::None,
                    took: LIMIT,
                    trouble: trouble.filter_map(|ipad| ipad.trouble).next(),
                };
            }
            Fallback::Sorry | Fallback::NotInstalled(_)
                if !self.ipads.values().any(|ipad| {
                    let new = ipad.way == Way::Own
                        && now.saturating_sub(ipad.way_since) < STAYS
                        && ipad.spent >= LIMIT;
                    late(ipad) || new
                }) =>
            {
                self.fallback = Fallback::No;
            }
            _ => {}
        }
    }

    /// The event is there while an iPad needs it to come up our way.
    fn hold(&mut self, acts: &mut Vec<Act>) {
        let wanted = self.own
            && !self.handing_over()
            && match self.service {
                Service::Away => true,
                Service::Lists(_) => self.held,
                Service::Unknown => false,
            }
            && self.ipads.values().any(|ipad| ipad.driver && !ipad.yielded);
        if wanted != self.held {
            self.held = wanted;
            acts.push(if wanted { Act::Hold } else { Act::LetGo });
        }
    }

    /// Apple's service is to have the iPads now.
    fn handing_over(&self) -> bool {
        use Fallback::*;
        matches!(
            self.fallback,
            LettingGo { .. } | Starting { .. } | Leaving { .. } | App { .. } | Replug
        )
    }

    fn fall_back(&mut self, now: Duration, plugged: &[Plugged], acts: &mut Vec<Act>) {
        let over = |since: Duration, limit: Duration| now.saturating_sub(since) >= limit;
        let answers = matches!(self.service, Service::Lists(_));
        let listed = self.ipads.values().any(|ipad| ipad.way == Way::Apple);
        if self.handing_over() && listed {
            self.fallback = Fallback::No;
        }
        self.fallback = match self.fallback {
            Fallback::LettingGo { since, again } => {
                let gone = plugged.iter().all(|seen| seen.port.is_none());
                // Its service takes only an iPad that arrives while it runs.
                // So it starts right after a look of the driver, and is up
                // before the next one brings the interface.
                let right = plugged
                    .first()
                    .and_then(|seen| seen.arrived)
                    .is_none_or(|ago| {
                        let ms = ago.as_millis() % DRIVER_LOOKS.as_millis();
                        (100..RIGHT_AFTER.as_millis()).contains(&ms)
                    });
                if answers {
                    // The user opened it meanwhile.
                    Fallback::Starting { since: now, again }
                } else if gone && right || over(since, LETS_GO + DRIVER_LOOKS) {
                    acts.push(Act::StartService);
                    Fallback::Starting { since: now, again }
                } else {
                    self.fallback
                }
            }
            Fallback::Starting { since, again } if over(since, STARTS) => {
                acts.push(Act::LeaveService);
                if again {
                    acts.push(Act::OpenApp);
                    Fallback::App { since: now }
                } else {
                    Fallback::Leaving { since: now }
                }
            }
            Fallback::Leaving { .. } if !answers => Fallback::LettingGo {
                since: now,
                again: true,
            },
            Fallback::Leaving { since } if over(since, LEAVES) => {
                acts.push(Act::OpenApp);
                Fallback::App { since: now }
            }
            Fallback::App { since } if over(since, STARTS) => Fallback::Replug,
            // Closed again, before the iPad was put in anew.
            Fallback::Replug if !answers && over(self.service_since, SERVICE_GONE) => {
                self.start_again();
                Fallback::No
            }
            same => same,
        };
    }

    fn start_again(&mut self) {
        for ipad in self.ipads.values_mut() {
            (ipad.spent, ipad.silent) = (Duration::ZERO, Duration::ZERO);
            ipad.trouble = None;
        }
    }

    /// The interface of `key` is open and the iPad has answered, or not.
    /// Whether to keep it.
    pub fn opened(&mut self, key: &str, result: Result<(), Trouble>) -> bool {
        let now = self.last;
        let handing = self.handing_over();
        let Some(ipad) = self.ipads.get_mut(key) else {
            return false;
        };
        // Pulled out, listed by Apple's service or given to it meanwhile.
        if !std::mem::take(&mut ipad.opening) || handing || ipad.yielded {
            return false;
        }
        match result {
            Ok(()) => {
                ipad.way = Way::Own;
                ipad.way_since = now;
                self.told = Told {
                    way: Way::Own,
                    took: now.saturating_sub(ipad.ready_since.unwrap_or(now)),
                    trouble: ipad.trouble,
                };
                true
            }
            Err(trouble) => {
                ipad.trouble = Some(trouble);
                ipad.retry = now + RETRY;
                false
            }
        }
    }

    /// The connection to `key` ended by itself.
    pub fn ended(&mut self, key: &str) {
        let now = self.last;
        if let Some(ipad) = self.ipads.get_mut(key) {
            if ipad.way == Way::Own {
                // One that ends again and again still runs out of time.
                let lasted = now.saturating_sub(ipad.way_since);
                ipad.spent = if lasted < LIMIT {
                    ipad.spent + lasted
                } else {
                    Duration::ZERO
                };
                ipad.way = Way::None;
                ipad.ready_since = Some(now);
                ipad.trouble = Some(Trouble::Ended);
                ipad.retry = now;
            }
        }
    }

    /// The event can't be held, so the interface won't come by itself.
    pub fn cant_hold(&mut self) {
        for ipad in self.ipads.values_mut() {
            ipad.trouble = Some(Trouble::Event);
        }
    }

    pub fn order(&mut self, order: Order) -> Vec<Act> {
        let mut acts = Vec::new();
        match order {
            Order::LetGo => {
                for (key, ipad) in &mut self.ipads {
                    if ipad.way == Way::Own || ipad.opening {
                        acts.push(Act::Close(key.clone()));
                        (ipad.way, ipad.opening, ipad.yielded) = (Way::None, false, true);
                    }
                }
            }
            Order::Install => {
                self.fallback = Fallback::Installing;
                acts.push(Act::Install);
            }
            Order::UseApple => self.use_apple(&mut acts),
            Order::TryAgain => {
                self.wifi = false;
                if !self.handing_over() {
                    self.start_again();
                }
            }
            Order::UseWifi => {
                if self.fallback == Fallback::Installing {
                    acts.push(Act::StopInstall);
                }
                self.wifi = true;
                self.fallback = Fallback::No;
            }
        }
        self.hold(&mut acts);
        acts
    }

    fn use_apple(&mut self, acts: &mut Vec<Act>) {
        for (key, ipad) in &mut self.ipads {
            if ipad.way == Way::Own || ipad.opening {
                acts.push(Act::Close(key.clone()));
                (ipad.way, ipad.opening) = (Way::None, false);
            }
        }
        self.fallback = if matches!(self.service, Service::Lists(_)) {
            Fallback::Replug
        } else {
            Fallback::LettingGo {
                since: self.last,
                again: false,
            }
        };
    }

    /// Apple Devices has been installed, or why it hasn't.
    pub fn installed(&mut self, result: Result<(), NotInstalled>) -> Vec<Act> {
        let mut acts = Vec::new();
        if self.fallback == Fallback::Installing {
            match result {
                Ok(()) => self.use_apple(&mut acts),
                Err(why) => self.fallback = Fallback::NotInstalled(why),
            }
            self.hold(&mut acts);
        }
        acts
    }

    pub fn say(&self) -> Say {
        let here = || self.ipads.values().filter(|ipad| ipad.missing.is_none());
        match self.fallback {
            Fallback::Sorry => return Say::Sorry,
            Fallback::Installing => return Say::Installing,
            Fallback::NotInstalled(why) => return Say::NotInstalled(why),
            Fallback::LettingGo { .. }
            | Fallback::Starting { .. }
            | Fallback::Leaving { .. }
            | Fallback::App { .. } => return Say::Starting,
            Fallback::Replug => return Say::Replug,
            Fallback::No => {}
        }
        if here().any(|ipad| ipad.yielded) {
            Say::LetGo
        } else if matches!(self.service, Service::Lists(_)) && here().any(|i| i.way == Way::Own) {
            Say::CantSee
        } else if !self.wifi
            && here().any(|ipad| ipad.way == Way::None && ipad.driver && ipad.waits())
        {
            Say::Unlock
        } else if !self.wifi
            && here().any(|ipad| {
                let waited = self.last.saturating_sub(ipad.since);
                !ipad.driver && ipad.way == Way::None && waited >= SETS_UP
            })
        {
            Say::GettingReady
        } else if here().any(|ipad| ipad.way == Way::None && ipad.spent >= LIMIT) {
            Say::Failed
        } else {
            Say::Nothing
        }
    }

    pub fn told(&self) -> Told {
        self.told
    }

    /// Something is about to change, so look often.
    pub fn busy(&self) -> bool {
        self.handing_over()
            || self.ipads.values().any(|ipad| {
                ipad.way == Way::None && ipad.driver && ipad.spent < LIMIT && !ipad.yielded
            })
    }
}
