//! Which way an iPad on the cable takes, and what the user hears about it.
//! Knows nothing of Windows: it is told what there is to see, and says what
//! to do.
//!
//! The order: Apple's service, when it answers and lists the iPad. Otherwise
//! our own way. When neither has worked for [`LIMIT`], the window offers
//! Apple Devices, and Wi-Fi is always one click away.
//!
//! Only an iPad that somebody wants here goes our own way ([`Wish`]). Any
//! other stays as Windows has it.

use std::collections::{BTreeMap, HashMap, HashSet};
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
pub const SERVICE_GONE: Duration = Duration::from_secs(5);
/// Apple's driver looks this often whether to show the iPad's second
/// interface, counted from the iPad's arrival.
const DRIVER_LOOKS: Duration = Duration::from_secs(5);
/// So one that leaves sooner after it came was pulled out.
const FIRST_LOOK: Duration = Duration::from_secs(3);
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
/// An iPad may bring its second interface up by leaving and coming back, and
/// that may go wrong. So often it is tried.
const RESETS: u32 = 3;
/// One that left for that reason is waited for this long.
const SLOW: Duration = Duration::from_secs(60);
/// A connection over which the iPad has answered is there after this long,
/// and the window goes.
const STAYS: Duration = Duration::from_secs(3);
/// Between two tries to open the interface.
const RETRY: Duration = Duration::from_secs(2);
/// After a connection that ended: nobody else may have the interface then.
const REOPENS: Duration = Duration::from_millis(500);
/// Opening or closing the interface takes no longer, unless the driver hangs.
pub const HANGS: Duration = Duration::from_secs(5);
/// Nobody looked for longer than this: the PC slept.
const SLEPT: Duration = Duration::from_secs(10);
/// An iPad may be gone for a moment right after the PC woke. By then it is
/// back.
const WAKES: Duration = Duration::from_secs(10);

/// An iPad on a cable, as Windows has it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Plugged {
    /// Its serial number, which stays in here: no `Debug`.
    pub key: String,
    /// An iPhone. Many of them only charge here.
    pub iphone: bool,
    /// Windows has set it up with Apple's driver.
    pub driver: bool,
    /// Where its second interface is, once Apple's driver shows it.
    pub port: Option<String>,
    /// Since it arrived.
    pub arrived: Option<Duration>,
    /// Which socket of the PC it is in.
    pub socket: Option<String>,
    /// It has used our app over a cable here before.
    pub known: bool,
    /// Tunnels through Apple's service are still open.
    pub tunnels: bool,
}

/// Who wants an iPad here that has never used our app over a cable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wish {
    #[default]
    Nobody,
    /// An iPad or iPhone is connected over Wi-Fi. When only one of its kind is
    /// on a cable, that is probably it.
    Wifi { iphone: bool },
    /// Somebody has our window open and no iPad is connected. It waits for an
    /// iPad or an iPhone, or can't know because this PC never met one.
    Person { iphone: Option<bool> },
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
    /// Windows' driver doesn't answer.
    Stuck,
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
            Self::Stuck => "stuck",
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
    /// The Store asks for a yes to something our window doesn't show.
    Terms,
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
            Self::Terms => "terms",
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
    /// The iPad says nothing. It may be locked, or ask whether to trust this
    /// PC: nobody can tell from here.
    Unlock,
    /// The window: it didn't connect, and Apple Devices can do it.
    Sorry,
    /// The window: Windows' driver hangs, and only somebody's hand helps.
    Unplug,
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
            Sorry | Unplug | Installing | NotInstalled(_) | Starting | Replug
        )
    }

    /// The cable was tried and didn't connect.
    pub fn failed(self) -> bool {
        use Say::*;
        matches!(self, Sorry | Unplug | NotInstalled(_) | Failed)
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

/// Whether an iPad may go our own way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wanted {
    No,
    /// [`Wish::Wifi`], or an iPhone nobody named: nothing is said about it.
    Quietly,
    Yes,
}

struct Ipad {
    way: Way,
    wanted: Wanted,
    /// Not any more, until it is plugged in again: it isn't ours, or doesn't
    /// come up.
    left: Option<Duration>,
    driver: bool,
    port: bool,
    socket: Option<String>,
    since: Duration,
    iphone: bool,
    /// Since it came or came back.
    came: Duration,
    /// Since Windows set it up.
    ready_since: Option<Duration>,
    /// Since its second interface is there.
    port_since: Duration,
    way_since: Duration,
    /// How much of [`LIMIT`] is over, and of [`UNLOCKS`].
    spent: Duration,
    silent: Duration,
    /// How much of [`LIMIT`] is over for our app to answer, when nobody asked.
    quiet: Duration,
    trouble: Option<Trouble>,
    opening: bool,
    opening_since: Duration,
    retry: Duration,
    /// It has answered over this connection.
    answers: bool,
    /// It owes an answer over this connection and says nothing at all.
    mute: bool,
    /// Apple Devices is to have it, once it arrives anew.
    yielded: bool,
    missing: Option<Duration>,
    /// It is missing because its second interface comes or goes, and not
    /// because somebody took the cable out.
    changes: bool,
    /// Certainly somebody's hand: the driver hadn't looked at it yet.
    hand: bool,
    /// It went missing while the PC woke, and nobody may have touched it.
    wakes: bool,
    /// How often in a row it left before that interface was there.
    resets: u32,
    /// Another number each time somebody plugs it in.
    plug: u64,
}

impl Ipad {
    fn new(now: Duration) -> Self {
        Self {
            way: Way::None,
            wanted: Wanted::No,
            left: None,
            driver: false,
            port: false,
            socket: None,
            since: now,
            iphone: false,
            came: now,
            ready_since: None,
            port_since: now,
            way_since: now,
            spent: Duration::ZERO,
            silent: Duration::ZERO,
            quiet: Duration::ZERO,
            trouble: None,
            opening: false,
            opening_since: now,
            retry: now,
            answers: false,
            mute: false,
            yielded: false,
            missing: None,
            changes: false,
            hand: false,
            wakes: false,
            resets: 0,
            plug: 0,
        }
    }

    /// It goes our own way, if Apple's service doesn't have it.
    fn for_us(&self) -> bool {
        self.driver && self.wanted != Wanted::No && self.left.is_none() && !self.yielded
    }

    /// Its clock starts now.
    fn start_again(&mut self) {
        (self.spent, self.silent, self.trouble) = (Duration::ZERO, Duration::ZERO, None);
        (self.left, self.resets) = (None, 0);
    }

    /// Its way ends here. Whether there is something to close.
    fn stop(&mut self) -> bool {
        let ours = self.way == Way::Own || self.opening;
        (self.way, self.opening, self.answers) = (Way::None, false, false);
        self.mute = false;
        ours
    }

    /// Locked, or waiting for its user to trust this PC, as far as we know.
    fn waits(&self) -> bool {
        self.trouble == Some(Trouble::Silent) && self.silent < UNLOCKS
    }

    /// Our way is tried, or about to be.
    fn is_tried(&self) -> bool {
        self.way == Way::None && self.for_us() && self.spent < LIMIT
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
    /// Whether the event was there at the look before.
    event: bool,
    /// It can't be held, so not before then.
    hold_again: Duration,
    woke: Option<Duration>,
    ipads: BTreeMap<String, Ipad>,
    service: Service,
    service_since: Duration,
    service_ever: bool,
    fallback: Fallback,
    /// The user chose Wi-Fi: the window doesn't come again.
    wifi: bool,
    /// Somebody looks at the page where an iPad is connected.
    asked: bool,
    told: Told,
    plugs: u64,
}

impl Ways {
    pub fn new(own: bool) -> Self {
        Self {
            own,
            last: Duration::ZERO,
            held: false,
            event: false,
            hold_again: Duration::ZERO,
            woke: None,
            ipads: BTreeMap::new(),
            service: Service::Unknown,
            service_since: Duration::ZERO,
            service_ever: false,
            fallback: Fallback::No,
            wifi: false,
            asked: false,
            told: Told::default(),
            plugs: 0,
        }
    }

    /// Our own way takes nobody any more. An iPad that is on it stays until
    /// its connection ends.
    pub fn turn_off(&mut self) {
        self.own = false;
    }

    /// One look at the cable and at Apple's service. `now` only grows.
    pub fn look(
        &mut self,
        now: Duration,
        service: Service,
        wish: Wish,
        plugged: &[Plugged],
    ) -> Vec<Act> {
        let mut acts = Vec::new();
        let mut passed = now.saturating_sub(self.last);
        self.last = now;
        self.asked = matches!(wish, Wish::Person { .. });
        if passed > SLEPT {
            passed = Duration::ZERO;
            self.service_since = now;
            self.woke = Some(now);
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
        self.want(now, passed, wish, plugged, &mut acts);
        for (key, ipad) in &mut self.ipads {
            if ipad.missing.is_some() {
                continue;
            }
            let listed = matches!(&self.service, Service::Lists(keys) if keys.contains(key));
            if listed {
                if ipad.way != Way::Apple {
                    if ipad.stop() {
                        acts.push(Act::Close(key.clone()));
                    }
                    ipad.way = Way::Apple;
                    ipad.way_since = now;
                    self.told = Told {
                        way: Way::Apple,
                        took: now.saturating_sub(ipad.ready_since.unwrap_or(now)),
                        trouble: ipad.trouble,
                    };
                }
                ipad.start_again();
                ipad.yielded = false;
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

    /// Apple's driver shows the second interface while somebody has the event.
    fn event(&self) -> bool {
        self.held || matches!(self.service, Service::Lists(_))
    }

    /// Who is on a cable.
    fn see(&mut self, now: Duration, plugged: &[Plugged], acts: &mut Vec<Act>) {
        let event = self.event();
        // The driver may have looked just before it changed.
        let before = std::mem::replace(&mut self.event, event);
        let waking = (self.woke).is_some_and(|woke| now.saturating_sub(woke) < WAKES);
        for seen in plugged {
            let new = !self.ipads.contains_key(&seen.key);
            let ipad = (self.ipads.entry(seen.key.clone())).or_insert_with(|| Ipad::new(now));
            let missing = ipad.missing.take();
            // Whether somebody plugged it in, or only its interface changed.
            let mut plugged_in = new;
            if let Some(since) = missing {
                let gone_for = now.saturating_sub(since);
                // One we gave up is only taken away once more, and not for long.
                let changes = (std::mem::take(&mut ipad.changes) || ipad.port != event)
                    && !std::mem::take(&mut ipad.hand)
                    && (ipad.left.is_none() || gone_for <= LETS_GO);
                if !changes {
                    plugged_in = !(ipad.wakes && ipad.socket == seen.socket);
                    *ipad = Ipad {
                        plug: ipad.plug,
                        ..Ipad::new(now)
                    };
                } else {
                    if ipad.left.is_none() && !ipad.port {
                        ipad.resets += 1;
                    }
                    if gone_for > COMES_BACK {
                        *ipad = Ipad {
                            wanted: ipad.wanted,
                            left: ipad.left,
                            resets: ipad.resets,
                            plug: ipad.plug,
                            ..Ipad::new(now)
                        };
                    }
                    if ipad.resets >= RESETS {
                        // It doesn't come up, and trying on only takes it
                        // away from Windows again and again.
                        ipad.left.get_or_insert(now);
                        (ipad.spent, ipad.trouble) = (LIMIT, Some(Trouble::NoInterface));
                    }
                    (ipad.port, ipad.yielded) = (false, false);
                }
                ipad.came = now;
            }
            if plugged_in {
                self.plugs += 1;
                ipad.plug = self.plugs;
            }
            if self.fallback == Fallback::Replug && (new || missing.is_some()) {
                // Apple's service takes it now, or everything starts from
                // the beginning.
                self.fallback = Fallback::No;
                ipad.start_again();
            }
            if seen.driver && !ipad.driver {
                ipad.ready_since = Some(now);
            }
            if seen.port.is_some() && !ipad.port {
                (ipad.port_since, ipad.retry) = (now, now);
            }
            (ipad.driver, ipad.port) = (seen.driver, seen.port.is_some());
            ipad.iphone = seen.iphone;
            (ipad.socket, ipad.wakes) = (seen.socket.clone(), false);
        }
        self.ipads.retain(|key, ipad| {
            if plugged.iter().any(|seen| seen.key == *key) {
                return true;
            }
            if ipad.missing.is_none() {
                ipad.missing = Some(now);
                if ipad.stop() {
                    acts.push(Act::Close(key.clone()));
                }
                // Its interface was about to change with the event.
                ipad.hand = !ipad.port && now.saturating_sub(ipad.came) < FIRST_LOOK;
                ipad.changes = !ipad.hand && (ipad.port != event || ipad.port != before);
                ipad.wakes = waking;
            }
            // The driver looks at the event again when the iPad is back, so
            // a quick replug finds it there.
            let waits = if ipad.changes { SLOW } else { LETS_GO };
            now.saturating_sub(ipad.missing.unwrap_or(now)) <= waits
        });
        if self.fallback == Fallback::Replug
            && self.ipads.values().all(|ipad| ipad.missing.is_some())
        {
            self.fallback = Fallback::No;
            self.start_again();
        }
    }

    /// Which iPads may go our own way.
    fn want(
        &mut self,
        now: Duration,
        passed: Duration,
        wish: Wish,
        plugged: &[Plugged],
        acts: &mut Vec<Act>,
    ) {
        for seen in plugged {
            let Some(ipad) = self.ipads.get_mut(&seen.key) else {
                continue;
            };
            let before = ipad.wanted;
            let alone = || {
                plugged
                    .iter()
                    .filter(|other| other.iphone == seen.iphone)
                    .count()
                    == 1
            };
            let (meant, perhaps) = match wish {
                Wish::Nobody => (false, false),
                Wish::Wifi { iphone } => (false, iphone == seen.iphone && alone()),
                // An iPhone may only charge, and our event makes it connect anew.
                Wish::Person { iphone } => (
                    iphone == Some(true) || !seen.iphone,
                    iphone.is_none() && alone(),
                ),
            };
            if seen.known || meant {
                ipad.wanted = Wanted::Yes;
            } else if before == Wanted::No && perhaps {
                ipad.wanted = Wanted::Quietly;
            }
            if ipad.wanted != before {
                ipad.start_again();
                ipad.quiet = Duration::ZERO;
                if ipad.driver && ipad.way == Way::None {
                    ipad.ready_since = Some(now);
                }
            }
            if ipad.wanted == Wanted::Quietly && ipad.for_us() && ipad.way != Way::Apple {
                // The first time somebody has to trust this PC, and type the
                // iPad's code for it.
                let silent = ipad.way == Way::None && ipad.trouble == Some(Trouble::Silent);
                if !silent {
                    ipad.quiet += passed;
                }
                if ipad.quiet >= LIMIT || silent && ipad.silent >= UNLOCKS {
                    // Our app isn't on it, or not open.
                    ipad.left = Some(now);
                    if ipad.stop() {
                        acts.push(Act::Close(seen.key.clone()));
                    }
                }
            }
        }
    }

    fn own_way(
        &mut self,
        now: Duration,
        passed: Duration,
        plugged: &[Plugged],
        acts: &mut Vec<Act>,
    ) {
        let handing = self.handing_over();
        let service_gone = self.service_gone(now);
        if service_gone && self.service_ever {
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
            if ipad.way != Way::None || !ipad.for_us() {
                continue;
            }
            // Apple's service comes first, and only one of us can have it.
            let free = match self.service {
                Service::Unknown => continue,
                Service::Away => service_gone && !seen.tunnels,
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
            if ipad.opening && now.saturating_sub(ipad.opening_since) >= HANGS {
                ipad.trouble = Some(Trouble::Stuck);
            } else if ipad.spent >= LIMIT && !ipad.opening {
                ipad.trouble.get_or_insert(Trouble::NoInterface);
            }
            let Some(path) = &seen.port else {
                continue;
            };
            if free && !handing && !ipad.opening && now >= ipad.retry {
                (ipad.opening, ipad.opening_since) = (true, now);
                acts.push(Act::Open {
                    key: seen.key.clone(),
                    path: path.clone(),
                });
            }
        }
        let late = |ipad: &Ipad| {
            ipad.missing.is_none()
                && ipad.wanted == Wanted::Yes
                && ipad.way == Way::None
                && ipad.spent >= LIMIT
                && ipad.driver
        };
        match self.fallback {
            // One that is just being opened gets that far first.
            Fallback::No
                if !self.wifi
                    && (self.ipads.values()).any(|ipad| late(ipad) && ipad.trouble.is_some()) =>
            {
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
                    let lasts = now.saturating_sub(ipad.way_since) >= STAYS;
                    let new =
                        ipad.way == Way::Own && !(ipad.answers && lasts) && ipad.spent >= LIMIT;
                    late(ipad) || new
                }) =>
            {
                self.fallback = Fallback::No;
            }
            _ => {}
        }
    }

    /// Apple's service isn't there, and not only for one failed answer.
    fn service_gone(&self, now: Duration) -> bool {
        let away_for = now.saturating_sub(self.service_since);
        self.service == Service::Away && (!self.service_ever || away_for >= SERVICE_GONE)
    }

    /// The event is there while an iPad needs it to come up our way.
    fn hold(&mut self, acts: &mut Vec<Act>) {
        // Taken only when Apple's service is gone. Kept for an iPad that is
        // ours already or that Apple's service doesn't see.
        let may = self.held && self.service != Service::Unknown || self.service_gone(self.last);
        // Turned off, it is held for those that are ours until they end.
        let wants = |ipad: &Ipad| {
            ipad.for_us() && (ipad.way == Way::Own || self.own && ipad.way == Way::None)
        };
        let wanted = !self.handing_over()
            && may
            && (self.held || self.last >= self.hold_again)
            && self.ipads.values().any(wants);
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
                let meant = |seen: &&Plugged| {
                    let ipad = self.ipads.get(&seen.key);
                    ipad.is_some_and(|ipad| ipad.wanted == Wanted::Yes)
                };
                let right = plugged
                    .iter()
                    .find(meant)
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
            ipad.start_again();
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
        // Pulled out, listed by Apple's service or given to it meanwhile, or
        // our way was turned off.
        if !std::mem::take(&mut ipad.opening) || handing || !ipad.for_us() || !self.own {
            return false;
        }
        match result {
            Ok(()) => {
                ipad.resets = 0;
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

    /// The connection before is still being closed, so `key` is opened a
    /// little later.
    pub fn not_yet(&mut self, key: &str) {
        if let Some(ipad) = self.ipads.get_mut(key) {
            (ipad.opening, ipad.retry) = (false, self.last + REOPENS);
        }
    }

    /// The iPad has answered a call, whatever its answer was.
    pub fn answers(&mut self, key: &str) {
        if let Some(ipad) = self.ipads.get_mut(key) {
            ipad.answers = ipad.way == Way::Own;
        }
    }

    /// Whether `key` says nothing at all over this connection. It may be
    /// locked, so the connection stays.
    pub fn mute(&mut self, key: &str, mute: bool) {
        if let Some(ipad) = self.ipads.get_mut(key) {
            ipad.mute = mute && ipad.way == Way::Own;
        }
    }

    /// The connection to `key` ended by itself.
    pub fn ended(&mut self, key: &str, now: Duration) {
        if let Some(ipad) = self.ipads.get_mut(key) {
            if ipad.way == Way::Own {
                // One that ends again and again still runs out of time.
                let lasted = now.saturating_sub(ipad.way_since);
                ipad.spent = if lasted < LIMIT {
                    ipad.spent + lasted
                } else {
                    Duration::ZERO
                };
                ipad.stop();
                ipad.ready_since = Some(now);
                ipad.trouble = Some(Trouble::Ended);
                ipad.retry = now + REOPENS;
            }
        }
    }

    /// The event can't be held, so the interface won't come by itself. It is
    /// tried again.
    pub fn cant_hold(&mut self) {
        (self.held, self.hold_again) = (false, self.last + RETRY);
        for ipad in self.ipads.values_mut() {
            ipad.trouble = Some(Trouble::Event);
        }
    }

    pub fn order(&mut self, order: Order) -> Vec<Act> {
        let mut acts = Vec::new();
        if [Order::Install, Order::UseApple, Order::TryAgain].contains(&order) {
            // Somebody wants the cable, also in another place of our window.
            for ipad in self.ipads.values_mut() {
                ipad.wanted = Wanted::Yes;
            }
        }
        match order {
            Order::LetGo => {
                for (key, ipad) in &mut self.ipads {
                    if ipad.stop() {
                        acts.push(Act::Close(key.clone()));
                        ipad.yielded = true;
                    }
                }
            }
            // One at a time, and the service it is for is on its way.
            Order::Install if self.fallback == Fallback::Installing || self.handing_over() => {}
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
            if ipad.stop() {
                acts.push(Act::Close(key.clone()));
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
        // Nothing about an iPad nobody asked for.
        let here = || {
            let ipads = self.ipads.values();
            ipads.filter(|ipad| ipad.missing.is_none() && ipad.wanted == Wanted::Yes)
        };
        match self.fallback {
            Fallback::Sorry if here().any(|ipad| ipad.trouble == Some(Trouble::Stuck)) => {
                return Say::Unplug
            }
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
            && here().any(|ipad| {
                let waits = ipad.way == Way::None && ipad.driver && ipad.waits();
                waits || ipad.mute && self.asked
            })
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

    /// What there is to say is about an iPhone, not an iPad.
    pub fn about_iphone(&self) -> bool {
        let mut meant = (self.ipads.values())
            .filter(|ipad| ipad.wanted == Wanted::Yes)
            .peekable();
        meant.peek().is_some() && meant.all(|ipad| ipad.iphone)
    }

    /// The iPads on a cable, with a number that changes each time somebody
    /// plugs one in. Also those that only leave because their second
    /// interface comes or goes.
    pub fn here(&self) -> HashMap<String, u64> {
        let is_here = |ipad: &Ipad| match ipad.missing {
            Some(since) => {
                let gone_for = self.last.saturating_sub(since);
                ipad.changes && gone_for <= COMES_BACK || ipad.wakes && gone_for < WAKES
            }
            None => true,
        };
        let here = self.ipads.iter().filter(|(_, ipad)| is_here(ipad));
        here.map(|(key, ipad)| (key.clone(), ipad.plug)).collect()
    }

    pub fn told(&self) -> Told {
        self.told
    }

    /// Something is about to change, so look often.
    pub fn busy(&self) -> bool {
        self.handing_over() || self.ipads.values().any(Ipad::is_tried)
    }

    /// Somebody can expect an iPad here to connect. Not one that nobody
    /// takes, and not an iPhone that may only charge.
    pub fn trying(&self) -> bool {
        let charges = |ipad: &Ipad| ipad.iphone && ipad.wanted != Wanted::Yes;
        let here = |ipad: &&Ipad| ipad.missing.is_none() && !charges(ipad);
        let sets_up = |ipad: &Ipad| !ipad.driver && ipad.wanted != Wanted::No;
        self.fallback == Fallback::Installing
            || self.handing_over()
            || (self.ipads.values().filter(here)).any(|ipad| ipad.is_tried() || sets_up(ipad))
    }
}
