//! Second-screen virtual displays: one per connected client, made in the
//! client's saved display profile (`crate::display_profile`).
//!
//! [`VirtualDisplayManager`] creates, changes and removes displays and
//! reports their IDs and bounds. [`mac`] implements it with the private
//! `CGVirtualDisplay` API, the way Chromium's test helper and the phase 0
//! probe do. [`SecondScreen`] is the lifecycle on top: it keeps one display
//! for the connected device, in the size and on the side chosen for it,
//! reuses it when the same device reconnects (a Duo folding or unfolding
//! keeps its inner-size display), and replaces it when another device takes
//! over.
//!
//! The trait is also the seam for a display-owner helper process. macOS
//! removes a virtual display when the process that made it exits, and on
//! macOS 26 a display whose mode changed is reported to go away only that
//! way. If a real macOS 26 confirms it, a restartable helper owns the
//! displays and an implementation of this trait forwards each call to it;
//! nothing above the trait changes. The Windows host's virtual
//! display (`vdd.rs`) is a driver that is switched on and then found among
//! the outputs, with no display ID or mode at creation, so it stays on its
//! own path.

#[cfg(target_os = "macos")]
pub mod mac;
pub mod owner;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[cfg(test)]
use crate::arrangement::Side;
use crate::arrangement::{NotMoved, Placement, Screen};
use crate::display_profile::{desktop_sizes, profile_for, ClientScreen, DisplayProfile};
use crate::input::mac::display::DisplayBounds;

/// "EM": the vendor ID every EternalMonitor virtual display reports.
pub const VENDOR_ID: u32 = 0x454d;
/// The host's product ID. The phase 0 probe uses 0x0d00, so its saved
/// arrangement never applies to the host's displays.
pub const PRODUCT_ID: u32 = 0x0d01;

/// What to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySpec {
    pub name: String,
    /// With the vendor and product IDs, this is the identity macOS keys a
    /// display's saved arrangement by, so it is stable per device.
    pub serial: u32,
    pub profile: DisplayProfile,
    /// The sizes its desktop can have, in points, the wanted one first.
    pub sizes: Vec<(u32, u32)>,
    /// Every size drawn with one pixel a point: what macOS takes when it
    /// won't do Retina.
    pub plain: bool,
}

/// A display that exists.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualDisplay {
    /// `CGDirectDisplayID`.
    pub id: u32,
    pub serial: u32,
    pub profile: DisplayProfile,
    /// In global points, as placed when it came online.
    pub bounds: DisplayBounds,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayError {
    /// The private API is missing or changed shape on this macOS.
    Unavailable(String),
    CreateFailed(String),
    /// The display was made but its modes were refused.
    ModeRejected(String),
    /// The display did not come online in time.
    NotOnline(u32),
    /// The display was released but is still online.
    StillOnline(u32),
    /// macOS took the display away while its device was connected.
    TakenAway(u32),
    /// This happened, and the display is made again after a pause.
    Retrying(Box<DisplayError>),
}

impl std::fmt::Display for DisplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(why) => write!(f, "virtual displays are unavailable: {why}"),
            Self::CreateFailed(why) => write!(f, "virtual display creation failed: {why}"),
            Self::ModeRejected(why) => write!(f, "virtual display mode rejected: {why}"),
            Self::NotOnline(id) => write!(f, "virtual display {id} did not come online"),
            Self::StillOnline(id) => {
                write!(f, "virtual display {id} is still online after removal")
            }
            Self::TakenAway(id) => write!(f, "macOS removed virtual display {id}"),
            Self::Retrying(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for DisplayError {}

pub trait VirtualDisplayManager {
    fn create(&mut self, spec: &DisplaySpec) -> Result<VirtualDisplay, DisplayError>;
    /// Make `display` one of `spec`. The result may be a new display (a new
    /// ID) if the implementation recreates rather than switches modes.
    fn change_mode(
        &mut self,
        display: &VirtualDisplay,
        spec: &DisplaySpec,
    ) -> Result<VirtualDisplay, DisplayError>;
    /// Give the desktop on `display` this size, in points, as sharp as macOS
    /// draws it. Ok once it has it.
    fn set_size(&mut self, display: &VirtualDisplay, size: (u32, u32)) -> Result<(), DisplayError>;
    fn remove(&mut self, display: &VirtualDisplay) -> Result<(), DisplayError>;
    /// The display's bounds now; the user may have moved it. `None` once it
    /// is gone.
    fn bounds(&self, display: &VirtualDisplay) -> Option<DisplayBounds>;
    /// Move this host's display to `side` of the Mac's own screens
    /// ([`crate::arrangement::move_to`]).
    fn move_to(&mut self, side: Placement) -> Result<Vec<Screen>, NotMoved>;
    /// The Mac's screens now, this host's included.
    fn screens(&mut self) -> Vec<Screen>;
}

/// A display's desktop size in whole points.
pub fn size_of(bounds: DisplayBounds) -> (u32, u32) {
    (bounds.width.round() as u32, bounds.height.round() as u32)
}

/// A stable, non-zero serial for a device.
pub fn serial_for(device_id: u64) -> u32 {
    match (device_id ^ (device_id >> 32)) as u32 {
        0 => 1,
        serial => serial,
    }
}

/// The display name macOS shows in Displays settings.
pub fn display_name(device_name: &str) -> String {
    let device = device_name.trim();
    if device.is_empty() {
        "EternalMonitor".to_string()
    } else {
        format!("EternalMonitor ({device})")
    }
}

/// How long a new display must keep its size and its side before it counts
/// as placed, after each time it was given them. macOS can still be
/// arranging the screens when the first is done, and puts the display back
/// as it had it.
const SETTLES: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(5),
];
/// How often a size is asked for that macOS doesn't give the display, before
/// a new display is made that has only that one.
const SIZE_TRIES: usize = 2;

/// A display on its way to the size and the side the user gave its device.
#[derive(Debug, Default)]
struct Placing {
    /// The size it is to get.
    wanted: (u32, u32),
    moves: usize,
    /// When to look whether it stayed that way; at once if nothing was done.
    look: Option<Instant>,
}

/// How a display was left once it was placed.
#[derive(Debug)]
struct Placed {
    /// The size the app wanted for it.
    wanted: (u32, u32),
    /// The size it had.
    size: (u32, u32),
    /// The Mac's other screens, by their IDs.
    others: Vec<(u64, u32)>,
}

/// One second-screen display for the connected client.
pub struct SecondScreen<M: VirtualDisplayManager> {
    manager: M,
    active: Option<(u64, VirtualDisplay)>,
    device_name: String,
    /// Set from when the active display was made, or its size changed in the
    /// app, until it is as the user wants it. Afterwards only the user
    /// changes it.
    placing: Option<Placing>,
    placed: Option<Placed>,
    /// Make it without Retina: macOS didn't take the other kind.
    plain: bool,
    /// The size the active display was made for, the only one of a plain
    /// one.
    made_for: (u32, u32),
    /// A size the user gave it in macOS' display settings, until it is
    /// saved.
    picked: Option<(u32, u32)>,
}

impl<M: VirtualDisplayManager> SecondScreen<M> {
    pub fn new(manager: M) -> Self {
        Self {
            manager,
            active: None,
            device_name: String::new(),
            placing: None,
            placed: None,
            plain: false,
            made_for: (0, 0),
            picked: None,
        }
    }

    pub fn active(&self) -> Option<&VirtualDisplay> {
        self.active.as_ref().map(|(_, display)| display)
    }

    /// The active display and the device it was made for.
    pub fn active_for(&self) -> Option<(u64, VirtualDisplay)> {
        self.active
    }

    fn spec(&self, serial: u32, profile: DisplayProfile, wanted: (u32, u32)) -> DisplaySpec {
        let mut sizes = vec![wanted];
        if !self.plain {
            sizes.extend(desktop_sizes(profile).into_iter().filter(|s| *s != wanted));
        }
        DisplaySpec {
            name: display_name(&self.device_name),
            serial,
            profile,
            sizes,
            plain: self.plain,
        }
    }

    /// The active display is this one from now on, and new.
    fn made(&mut self, device_id: u64, display: VirtualDisplay, wanted: (u32, u32)) {
        self.made_for = wanted;
        self.active = Some((device_id, display));
        self.placing = Some(Placing {
            wanted,
            ..Default::default()
        });
        self.placed = None;
        self.picked = None;
    }

    /// The display for `client`, made or reused. A device that reconnects keeps its display
    /// whatever screen it reports now, so a Duo's fold never resizes it.
    /// Only a different saved profile changes it: a new refresh rate is a
    /// mode change, and a new size replaces the display. The size of its
    /// desktop is [`Self::stand`]'s.
    pub fn ensure(
        &mut self,
        client: ClientScreen,
        device_name: &str,
        saved: Option<DisplayProfile>,
        size: Option<(u32, u32)>,
    ) -> Result<VirtualDisplay, DisplayError> {
        let profile = profile_for(client, saved);
        let wanted = size.unwrap_or((profile.width_px, profile.height_px));
        self.device_name = device_name.into();
        if let Some((device_id, display)) = self.active {
            let same_size = (
                display.profile.width_px,
                display.profile.height_px,
                display.profile.hidpi,
            ) == (profile.width_px, profile.height_px, profile.hidpi);
            if device_id == client.device_id && same_size {
                if display.profile != profile {
                    let spec = self.spec(display.serial, profile, wanted);
                    let display = self.manager.change_mode(&display, &spec)?;
                    self.made(device_id, display, wanted);
                }
                let (_, display) = self.active.as_mut().expect("just seen or made");
                display.bounds = self.manager.bounds(display).unwrap_or(display.bounds);
                return Ok(*display);
            }
            self.release()?;
        }
        let spec = self.spec(serial_for(client.device_id), profile, wanted);
        match self.manager.create(&spec) {
            Ok(display) => {
                self.made(client.device_id, display, wanted);
                Ok(display)
            }
            Err(error) => {
                // The next try makes the other kind.
                self.plain = !self.plain;
                Err(error)
            }
        }
    }

    /// Whether macOS took the active display away.
    fn taken_away(&self) -> Option<u32> {
        let display = self.active()?;
        self.manager.bounds(display).is_none().then_some(display.id)
    }

    /// Give the display the size the user wants for its device, and a new one
    /// the side they put it on, if they ever moved it. Otherwise it stays
    /// where macOS has it. Called until it is placed: what macOS refuses or
    /// undoes while the screens settle is done again a few times. Once the
    /// display has stayed as it should be, it is never changed again without
    /// the user: the size they give it in macOS' settings stays, unless a
    /// screen came or went with it, which is macOS' own doing.
    pub fn stand(&mut self, side: Option<Placement>, size: Option<(u32, u32)>, now: Instant) {
        let Some((_, display)) = self.active else {
            return;
        };
        let own = (display.profile.width_px, display.profile.height_px);
        let wanted = size.unwrap_or(own);
        let Some(is) = self.manager.bounds(&display).map(size_of) else {
            return;
        };
        let screens = self.manager.screens();
        let mut others: Vec<_> = screens.iter().filter(|s| !s.ipad).map(|s| s.id).collect();
        others.sort_unstable();
        if let Some(placed) = self.placed.as_mut().filter(|_| self.placing.is_none()) {
            let asked = std::mem::replace(&mut placed.wanted, wanted) != wanted;
            let same_screens = std::mem::replace(&mut placed.others, others.clone()) == others;
            let changed = std::mem::replace(&mut placed.size, is) != is;
            if is == wanted {
                return;
            }
            if asked || changed && !same_screens {
                self.placing = Some(Placing {
                    wanted,
                    ..Default::default()
                });
            } else if changed {
                tracing::info!(size = ?is, "The second screen was given this size in System Settings");
                self.picked = Some(is);
            }
        }
        let Some(placing) = &mut self.placing else {
            return;
        };
        if placing.wanted != wanted {
            *placing = Placing {
                wanted,
                ..Default::default()
            };
        }
        let (moves, look) = (placing.moves, placing.look);
        if look.is_some_and(|at| now < at) {
            return;
        }
        let stayed = is == wanted && side.is_none_or(|side| side.matches(&screens));
        if look.is_some() && stayed || moves == SETTLES.len() {
            if !stayed {
                tracing::warn!(
                    ?side,
                    ?wanted,
                    ?is,
                    "Could not put the second screen as it was"
                );
            }
            self.placing = None;
            self.placed = Some(Placed {
                wanted,
                size: is,
                others,
            });
            return;
        }
        let hopeless = match self.plain {
            true => self.made_for != wanted,
            false => moves >= SIZE_TRIES,
        };
        if is != wanted && hopeless {
            return self.make_plain(wanted);
        }
        if let Err(error) = self.manager.set_size(&display, wanted) {
            tracing::warn!(?wanted, %error, "The second screen doesn't have its size yet");
        }
        if let Some(side) = side {
            if let Err(error) = self.manager.move_to(side) {
                tracing::info!(?side, ?error, "The second screen isn't on its side yet");
            }
        }
        self.read_bounds();
        self.placing = Some(Placing {
            wanted,
            moves: moves + 1,
            look: Some(now + SETTLES[moves]),
        });
    }

    /// macOS doesn't give the display this size: a new display that has only
    /// this one.
    fn make_plain(&mut self, wanted: (u32, u32)) {
        let Some((device_id, display)) = self.active.take() else {
            return;
        };
        self.plain = true;
        let spec = self.spec(display.serial, display.profile, wanted);
        tracing::warn!(
            ?wanted,
            "Making the second screen again with only this size"
        );
        match self.manager.change_mode(&display, &spec) {
            Ok(display) => self.made(device_id, display, wanted),
            // The next turn makes it, or counts why it can't.
            Err(error) => tracing::warn!(%error, "It could not be made"),
        }
    }

    fn read_bounds(&mut self) {
        if let Some((_, display)) = &mut self.active {
            display.bounds = self.manager.bounds(display).unwrap_or(display.bounds);
        }
    }

    pub fn move_to(&mut self, side: Placement) -> Result<Vec<Screen>, NotMoved> {
        if self.active.is_none() {
            return Err(NotMoved::NotExtended);
        }
        let result = self.manager.move_to(side);
        self.read_bounds();
        result
    }

    /// Remove the display, when its client is gone for good or the host
    /// quits. The display is forgotten even if removal fails: there is
    /// nothing more this process can do for it.
    pub fn release(&mut self) -> Result<(), DisplayError> {
        self.placing = None;
        self.placed = None;
        match self.active.take() {
            Some((_, display)) => {
                self.plain = false;
                self.manager.remove(&display)
            }
            None => Ok(()),
        }
    }
}

/// What the second screen is doing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SecondScreenStatus {
    /// Second screen is off, or nothing has asked yet.
    #[default]
    Off,
    /// No client is connected, so nothing is captured.
    Waiting,
    /// Capturing this virtual display.
    Active(u32),
    /// The display exists but ScreenCaptureKit does not offer it yet. The
    /// main display is mirrored meanwhile and the display is kept, so a
    /// later check can switch to it.
    NotCapturable(u32),
    /// The display could not be made, or macOS took it away. The main display
    /// is mirrored until the next try.
    Retrying(String),
    /// Every try failed; the main display is mirrored until the user asks
    /// again.
    Unavailable(String),
}

/// The live session's client, as the transport holds it now, with the
/// saved profile for its device. The display owner reads this itself on
/// every turn; it never comes from a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveClient {
    pub client: ClientScreen,
    pub device_name: String,
    pub saved: Option<DisplayProfile>,
    /// The side of the Mac's screens the user put it on, if they ever did.
    pub side: Option<Placement>,
    /// The size its desktop should have, in points; `None` for a point for
    /// each of its pixels.
    pub size: Option<(u32, u32)>,
}

/// A capture pass asking for "the display for the current session, or
/// mirror".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Want {
    /// `SettingsFile::mac_second_screen`.
    pub enabled: bool,
    /// How long a display outlives its client.
    pub grace: Duration,
    /// The device this capture pass saw connected, if any. Only a hint: it
    /// must match the live session's device for the request to make or
    /// replace a display; otherwise the request is stale.
    pub device: Option<u64>,
}

impl Want {
    /// Second screen off: remove the display now.
    pub fn off() -> Self {
        Self {
            enabled: false,
            grace: Duration::ZERO,
            device: None,
        }
    }
}

/// The shortest grace period; a setting below this, including 0, is
/// raised to it, so a session that drops for a moment keeps its display.
pub const MIN_GRACE: Duration = Duration::from_secs(5);

/// How long after a first-time save that did not happen (another writer
/// held the profiles' lock) the same device's is tried again.
pub const SAVE_RETRY: Duration = Duration::from_secs(5);

/// The pauses before a display that could not be made, or that macOS took
/// away, is made again. The Mac's screens can go dark for a moment each
/// time, so after the last one it is left alone until the user asks again or
/// the device comes back after a [`BREAK`].
pub const MAKE_PAUSES: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
];
/// A display that stood this long was fine: losing it starts the count anew.
pub const STEADY: Duration = Duration::from_secs(60);
/// A device that was gone this long starts the count anew when it comes back.
/// A shorter gap is its connection breaking off, which can go on for hours.
pub const BREAK: Duration = Duration::from_secs(60);
/// The most failures in an hour, however often the count starts anew: two
/// full rounds. After that only the user starts another.
pub const MOST_IN_AN_HOUR: usize = 2 * (MAKE_PAUSES.len() + 1);
const HOUR: Duration = Duration::from_secs(60 * 60);

/// What went wrong with the live device's display since the count started.
#[derive(Debug)]
struct Failures {
    device_id: u64,
    count: usize,
    last: DisplayError,
    /// When it is made again; `None` once every try is used up.
    again: Option<Instant>,
}

/// When a display goes away. A pipeline restart or a capture retry never
/// removes it; only these do:
/// - its client's session has been gone for the grace period, counted from
///   when the transport's session state ([`Keeper::observe`]) first showed
///   no session. Capture never reports a disconnect: a connected client's
///   display never expires, whatever capture is doing or how long it pauses;
/// - second screen is turned off;
/// - the live session's device profile changes size (`SecondScreen::ensure`),
///   or another device's session goes live and capture asks for it;
/// - the host quits (`release`).
///
/// A display that can't be made, or that macOS takes away, is made again
/// after each of the [`MAKE_PAUSES`], and then no more, and at most
/// [`MOST_IN_AN_HOUR`] times.
///
/// A client that reconnects within the grace period gets the same display,
/// so its windows stay where they were.
pub struct Keeper<M: VirtualDisplayManager> {
    screen: SecondScreen<M>,
    /// When the active display's client was first seen gone; `None` while
    /// it is connected.
    gone_since: Option<Instant>,
    grace: Duration,
    /// Saves the default profile of a device seen for the first time,
    /// never replacing a saved one.
    save_first: Box<dyn FnMut(u64, DisplayProfile)>,
    /// Keeps the size a device's display was given in macOS' settings.
    keep_size: Box<dyn FnMut(u64, (u32, u32))>,
    /// The device whose own request was served with no saved profile, and
    /// the profile its display was made in, until the store has one.
    unsaved: Option<(u64, DisplayProfile)>,
    /// When each device's first-time save may next be tried.
    next_save: BTreeMap<u64, Instant>,
    failures: Option<Failures>,
    /// When each display failed, for the last hour.
    failed_at: Vec<Instant>,
    /// When the session was first seen gone, with or without a display.
    left_at: Option<Instant>,
    /// When the active display was made.
    made_at: Option<Instant>,
}

impl<M: VirtualDisplayManager> Keeper<M> {
    pub fn new(manager: M) -> Self {
        Self {
            screen: SecondScreen::new(manager),
            gone_since: None,
            grace: MIN_GRACE,
            save_first: Box::new(|_, _| {}),
            keep_size: Box::new(|_, _| {}),
            unsaved: None,
            next_save: BTreeMap::new(),
            failures: None,
            failed_at: Vec::new(),
            left_at: None,
            made_at: None,
        }
    }

    /// Saves, through `save`, the profile a device with no saved profile
    /// gets the first time its own request is served
    /// ([`Self::save_first_profile`]). Nothing else writes profiles: a
    /// saved one changes only by an explicit edit.
    pub fn saving_first_profiles(
        mut self,
        save: impl FnMut(u64, DisplayProfile) + 'static,
    ) -> Self {
        self.save_first = Box::new(save);
        self
    }

    /// Keeps, through `keep`, a size the user gives a device's display in
    /// macOS' display settings.
    pub fn keeping_sizes(mut self, keep: impl FnMut(u64, (u32, u32)) + 'static) -> Self {
        self.keep_size = Box::new(keep);
        self
    }

    /// One turn of the display owner, the single source of truth for
    /// which device it serves. `live` is the transport's session as it is
    /// now. It is observed first and expiry is checked against it; only
    /// then is the request (if any) answered, against `live` too. A request
    /// was snapshotted earlier and may be stale: a stale one changes
    /// nothing.
    pub fn serve(
        &mut self,
        live: Option<&LiveClient>,
        want: Option<Want>,
        now: Instant,
    ) -> Option<Result<Option<VirtualDisplay>, DisplayError>> {
        self.observe(live.is_some(), now);
        if let Err(error) = self.expire(now) {
            tracing::warn!(%error, "The second-screen display did not go away");
        }
        let answer = want.map(|want| self.answer(want, live, now));
        let active = self.screen.active_for().map(|(device_id, _)| device_id);
        if let Some(live) = live.filter(|live| active == Some(live.client.device_id)) {
            self.stand(live, now);
        }
        answer
    }

    fn stand(&mut self, live: &LiveClient, now: Instant) {
        self.screen.stand(live.side, live.size, now);
        if let Some(size) = self.screen.picked.take() {
            (self.keep_size)(live.client.device_id, size);
        }
    }

    /// Whether a new display is still being put on its side: until then a
    /// change of side is macOS' own, not the user's.
    pub fn placing(&self) -> bool {
        self.screen.placing.is_some()
    }

    /// The user wants the second screen tried again.
    pub fn try_again(&mut self) {
        self.failures = None;
        self.failed_at.clear();
    }

    /// Whether the last hour has room for another try.
    fn may_try(&mut self, now: Instant) -> bool {
        self.failed_at.retain(|at| now.duration_since(*at) < HOUR);
        self.failed_at.len() < MOST_IN_AN_HOUR
    }

    /// Something that isn't the user starts the count anew, if it may.
    fn start_anew(&mut self, now: Instant) {
        if self.may_try(now) {
            self.failures = None;
        }
    }

    /// Notes that the display for `device_id` failed, and says whether it is
    /// tried again.
    fn failed(&mut self, device_id: u64, error: DisplayError, now: Instant) -> DisplayError {
        let count = self.failures.as_ref().map_or(0, |before| before.count);
        self.failed_at.push(now);
        let again = MAKE_PAUSES
            .get(count)
            .filter(|_| self.may_try(now))
            .map(|pause| now + *pause);
        match again {
            Some(_) => tracing::warn!(
                %error,
                tried = count + 1,
                pause = ?MAKE_PAUSES[count],
                "No second screen; mirroring the main display until the next try"
            ),
            None => tracing::warn!(
                %error,
                tried = count + 1,
                "No second screen; not trying again until the user asks"
            ),
        }
        self.failures = Some(Failures {
            device_id,
            count: count + 1,
            last: error,
            again,
        });
        self.why_not()
    }

    /// Why there is no display now.
    fn why_not(&self) -> DisplayError {
        let failures = self.failures.as_ref().expect("noted");
        match failures.again {
            Some(_) => DisplayError::Retrying(Box::new(failures.last.clone())),
            None => failures.last.clone(),
        }
    }

    /// Makes sure the live device has its display, if it may be made now.
    fn display_for(&mut self, live: &LiveClient, now: Instant) -> Result<(), DisplayError> {
        let device_id = live.client.device_id;
        if self
            .failures
            .as_ref()
            .is_some_and(|f| f.device_id != device_id)
        {
            self.start_anew(now);
        }
        if let Some(id) = self.screen.taken_away() {
            if self.made_at.is_some_and(|at| now - at >= STEADY) {
                self.start_anew(now);
            }
            // Nothing is online any more; this only lets go of it.
            let _ = self.screen.release();
            return Err(self.failed(device_id, DisplayError::TakenAway(id), now));
        }
        if self.screen.active().is_none()
            && self
                .failures
                .as_ref()
                .is_some_and(|failures| failures.again.is_none_or(|at| now < at))
        {
            return Err(self.why_not());
        }
        let before = self.screen.active().map(|display| display.id);
        let began = Instant::now();
        match self
            .screen
            .ensure(live.client, &live.device_name, live.saved, live.size)
        {
            Ok(display) => {
                if before != Some(display.id) {
                    self.made_at = Some(now);
                }
                Ok(())
            }
            Err(error) => {
                // A display that wouldn't change its mode isn't kept half
                // changed.
                let _ = self.screen.release();
                // macOS may have taken seconds; the pause comes after them.
                Err(self.failed(device_id, error, now + began.elapsed()))
            }
        }
    }

    /// The display to capture for the live session, or `None` to mirror.
    /// Only a request whose device matches the live session's can make or
    /// replace a display, and then only if the live device or its profile's
    /// size differs from the display's. Any other request is answered from
    /// the current state: the live device's display, or the one kept for a
    /// session that ended less than the grace period ago, or mirror (the
    /// next pass, which sees the live device, gets its display). No request
    /// expires the display: only `observe` and `expire` do. Only a matching
    /// request for a device with no saved profile marks one to be saved,
    /// its default, and the answer never waits for it.
    fn answer(
        &mut self,
        want: Want,
        live: Option<&LiveClient>,
        now: Instant,
    ) -> Result<Option<VirtualDisplay>, DisplayError> {
        self.grace = want.grace.max(MIN_GRACE);
        if !want.enabled {
            if self.screen.active().is_some() {
                tracing::info!("Second screen turned off; removing its display");
            }
            self.release()?;
            return Ok(None);
        }
        let current = self.screen.active_for();
        match live {
            Some(live) if want.device == Some(live.client.device_id) => {
                self.display_for(live, now)?;
                self.stand(live, now);
                let Some(display) = self.screen.active().copied() else {
                    return Ok(None);
                };
                self.gone_since = None;
                if live.saved.is_none() {
                    self.unsaved = Some((live.client.device_id, display.profile));
                }
                Ok(Some(display))
            }
            Some(live) => {
                if want.device.is_some() {
                    tracing::debug!(
                        live = live.client.device_id,
                        "A capture request for another device is stale; changing nothing"
                    );
                }
                Ok(current
                    .filter(|(device_id, _)| *device_id == live.client.device_id)
                    .map(|(_, display)| display))
            }
            None => Ok(current.map(|(_, display)| display)),
        }
    }

    /// The user put the live session's device on `side`.
    pub fn move_to(
        &mut self,
        side: impl Into<Placement>,
        live: Option<&LiveClient>,
    ) -> Result<Vec<Screen>, NotMoved> {
        let active = self.screen.active_for().map(|(device_id, _)| device_id);
        if active.is_none() || active != live.map(|live| live.client.device_id) {
            return Err(NotMoved::NotExtended);
        }
        self.screen.move_to(side.into())
    }

    /// Saves the profile a matching request marked, after the owner has
    /// answered it. `live` is the session the turn was served against. The
    /// save is tried only while that device is live with no saved profile,
    /// and at most once every `SAVE_RETRY` per device: the store skips it
    /// rather than wait for a busy lock, and a later turn of the owner
    /// tries again. It is dropped once the store has a profile for the
    /// device (saved here, or edited meanwhile) or another device is live.
    pub fn save_first_profile(&mut self, live: Option<&LiveClient>, now: Instant) {
        let Some((device_id, profile)) = self.unsaved else {
            return;
        };
        match live {
            Some(live) if live.client.device_id == device_id && live.saved.is_none() => {}
            Some(_) => {
                self.unsaved = None;
                return;
            }
            None => return,
        }
        self.next_save.retain(|_, at| *at > now);
        if self.next_save.contains_key(&device_id) {
            return;
        }
        self.next_save.insert(device_id, now + SAVE_RETRY);
        (self.save_first)(device_id, profile);
    }

    /// The transport's session state. An active session keeps the display;
    /// the first observation without one starts the grace period.
    pub fn observe(&mut self, session_active: bool, now: Instant) {
        if session_active {
            self.gone_since = None;
            let left = self.left_at.take();
            if left.is_some_and(|at| now.duration_since(at) >= BREAK) {
                self.start_anew(now);
            }
            return;
        }
        self.left_at.get_or_insert(now);
        if self.screen.active().is_some() && self.gone_since.is_none() {
            tracing::info!(grace = ?self.grace, "Second-screen session gone; keeping its display for the grace period");
            self.gone_since = Some(now);
        }
    }

    /// Removes the display once its client has been gone for the grace
    /// period. The owner calls this on its own timer too, so a display is
    /// removed on time even while no pipeline runs.
    pub fn expire(&mut self, now: Instant) -> Result<(), DisplayError> {
        match self.expires_at() {
            Some(at) if now >= at => {
                tracing::info!(grace = ?self.grace, "Client gone for the grace period; removing its display");
                self.gone_since = None;
                self.screen.release()
            }
            _ => Ok(()),
        }
    }

    /// When the active display will be removed if no client comes back;
    /// `None` while its client is connected.
    pub fn expires_at(&self) -> Option<Instant> {
        self.screen.active()?;
        self.gone_since.map(|at| at + self.grace)
    }

    /// The user turned the second screen or streaming off, or quits.
    pub fn release(&mut self) -> Result<(), DisplayError> {
        self.gone_since = None;
        self.try_again();
        self.screen.release()
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! A display manager that only keeps books.
    use super::*;

    #[derive(Debug, Clone, PartialEq)]
    pub enum Op {
        Create(DisplaySpec),
        ChangeMode(u32, DisplayProfile),
        Remove(u32),
    }

    #[derive(Debug, Default)]
    pub struct FakeDisplays {
        pub ops: Vec<Op>,
        pub online: Vec<VirtualDisplay>,
        pub next_id: u32,
        pub fail_create: Option<DisplayError>,
        pub fail_remove: bool,
        /// Change mode by destroying and recreating, as macOS 26 needs.
        pub recreate_on_change: bool,
        /// macOS takes no new arrangement.
        pub refuses_moves: bool,
        /// The sizes each display offers.
        pub sizes: BTreeMap<u32, Vec<(u32, u32)>>,
        /// The size macOS starts a new display in, whatever was wanted.
        pub starts_in: Option<(u32, u32)>,
        /// macOS gives no display another size.
        pub refuses_sizes: bool,
        /// Another of the Mac's own screens.
        pub another: bool,
    }

    /// Beside a 3440 by 1440 pt main display.
    impl crate::arrangement::Displays for FakeDisplays {
        type Layout = Vec<Screen>;

        fn read(&mut self) -> Option<(Vec<Screen>, Vec<Screen>)> {
            let mut screens = vec![Screen {
                id: (0, 1),
                ipad: false,
                left: 0,
                top: 0,
                width: 3440,
                height: 1440,
            }];
            screens.extend(self.another.then_some(Screen {
                id: (0, 2),
                ipad: false,
                left: -1920,
                top: 0,
                width: 1920,
                height: 1080,
            }));
            screens.extend(self.online.iter().map(|display| Screen {
                id: (0, display.id),
                ipad: true,
                left: display.bounds.x as i32,
                top: display.bounds.y as i32,
                width: display.bounds.width as i32,
                height: display.bounds.height as i32,
            }));
            Some((screens.clone(), screens))
        }

        fn moved(&self, _: &Vec<Screen>, screens: &[Screen]) -> Vec<Screen> {
            screens.to_vec()
        }

        fn check(&mut self, _: &Vec<Screen>) -> Result<(), i32> {
            Ok(())
        }

        fn apply(&mut self, layout: &Vec<Screen>, _: bool) -> Result<(), i32> {
            if self.refuses_moves {
                return Err(1000);
            }
            for display in &mut self.online {
                if let Some(screen) = layout.iter().find(|screen| screen.id.1 == display.id) {
                    display.bounds.x = screen.left.into();
                    display.bounds.y = screen.top.into();
                }
            }
            Ok(())
        }
    }

    impl FakeDisplays {
        fn bounds_for(&self, spec: &DisplaySpec) -> DisplayBounds {
            let (w, h) = self
                .starts_in
                .filter(|_| !spec.plain)
                .unwrap_or(spec.sizes[0]);
            // Right of a 3440-pt main display.
            DisplayBounds {
                x: 3440.0,
                y: 0.0,
                width: f64::from(w),
                height: f64::from(h),
            }
        }
    }

    impl VirtualDisplayManager for FakeDisplays {
        fn create(&mut self, spec: &DisplaySpec) -> Result<VirtualDisplay, DisplayError> {
            self.ops.push(Op::Create(spec.clone()));
            if let Some(error) = self.fail_create.clone() {
                return Err(error);
            }
            self.next_id += 1;
            let display = VirtualDisplay {
                id: 100 + self.next_id,
                serial: spec.serial,
                profile: spec.profile,
                bounds: self.bounds_for(spec),
            };
            self.sizes.insert(display.id, spec.sizes.clone());
            self.online.push(display);
            Ok(display)
        }

        fn change_mode(
            &mut self,
            display: &VirtualDisplay,
            spec: &DisplaySpec,
        ) -> Result<VirtualDisplay, DisplayError> {
            self.ops.push(Op::ChangeMode(display.id, spec.profile));
            let bounds = self.bounds_for(spec);
            let slot = self
                .online
                .iter_mut()
                .find(|online| online.id == display.id)
                .ok_or(DisplayError::NotOnline(display.id))?;
            if self.recreate_on_change {
                self.next_id += 1;
                slot.id = 100 + self.next_id;
            }
            slot.profile = spec.profile;
            slot.bounds = bounds;
            self.sizes.insert(slot.id, spec.sizes.clone());
            Ok(*slot)
        }

        fn set_size(
            &mut self,
            display: &VirtualDisplay,
            size: (u32, u32),
        ) -> Result<(), DisplayError> {
            if self.refuses_sizes || !self.sizes[&display.id].contains(&size) {
                return Err(DisplayError::ModeRejected("not offered".into()));
            }
            for online in self.online.iter_mut().filter(|o| o.id == display.id) {
                (online.bounds.width, online.bounds.height) = (size.0.into(), size.1.into());
            }
            Ok(())
        }

        fn remove(&mut self, display: &VirtualDisplay) -> Result<(), DisplayError> {
            self.ops.push(Op::Remove(display.id));
            if self.fail_remove {
                return Err(DisplayError::StillOnline(display.id));
            }
            self.online.retain(|online| online.id != display.id);
            Ok(())
        }

        fn bounds(&self, display: &VirtualDisplay) -> Option<DisplayBounds> {
            self.online
                .iter()
                .find(|online| online.id == display.id)
                .map(|online| online.bounds)
        }

        fn move_to(&mut self, side: Placement) -> Result<Vec<Screen>, NotMoved> {
            crate::arrangement::move_to(self, side)
        }

        fn screens(&mut self) -> Vec<Screen> {
            crate::arrangement::Displays::read(self).unwrap().0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeDisplays, Op};
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    const DUO: u64 = 0x0123_4567_89ab_cdef;

    fn client(device_id: u64, screen_px: (u16, u16)) -> ClientScreen {
        ClientScreen {
            device_id,
            screen_px,
            refresh_hz: 120,
        }
    }

    #[test]
    fn a_folded_first_connection_makes_the_inner_display_and_a_fold_keeps_it() {
        let mut screen = SecondScreen::new(FakeDisplays::default());
        let display = screen
            .ensure(client(DUO, (1398, 2034)), "My iPhone", None, None)
            .unwrap();
        assert_eq!(
            (display.profile.width_px, display.profile.height_px),
            (2670, 1878)
        );
        assert_eq!(
            (display.bounds.width, display.bounds.height),
            (2670.0, 1878.0)
        );
        // Unfolded, then folded again: same display, no mode change.
        for screen_px in [(1878, 2670), (1398, 2034), (2034, 1398)] {
            assert_eq!(
                screen.ensure(client(DUO, screen_px), "My iPhone", None, None),
                Ok(display)
            );
        }
        assert_eq!(
            screen.manager.ops,
            [Op::Create(DisplaySpec {
                name: "EternalMonitor (My iPhone)".into(),
                serial: serial_for(DUO),
                profile: display.profile,
                sizes: vec![(2670, 1878), (2002, 1408), (1334, 938)],
                plain: false,
            })]
        );
    }

    #[test]
    fn a_moved_display_reports_its_new_bounds() {
        let mut screen = SecondScreen::new(FakeDisplays::default());
        let display = screen
            .ensure(client(DUO, (2670, 1878)), "", None, None)
            .unwrap();
        screen.manager.online[0].bounds.x = -1335.0;
        let again = screen
            .ensure(client(DUO, (2670, 1878)), "", None, None)
            .unwrap();
        assert_eq!(again.id, display.id);
        assert_eq!(again.bounds.x, -1335.0);
    }

    #[test]
    fn a_changed_saved_refresh_changes_the_mode_even_by_recreation() {
        let mut screen = SecondScreen::new(FakeDisplays {
            recreate_on_change: true,
            ..Default::default()
        });
        let first = screen
            .ensure(client(DUO, (2670, 1878)), "", None, None)
            .unwrap();
        let at_60 = DisplayProfile {
            refresh_hz: 60,
            ..first.profile
        };
        let second = screen
            .ensure(client(DUO, (2670, 1878)), "", Some(at_60), None)
            .unwrap();
        assert_ne!(second.id, first.id);
        assert_eq!(second.profile, at_60);
        assert_eq!(screen.active(), Some(&second));
        assert_eq!(screen.manager.ops[1], Op::ChangeMode(first.id, at_60));
    }

    #[test]
    fn a_saved_profile_of_another_size_replaces_the_display() {
        let mut screen = SecondScreen::new(FakeDisplays::default());
        let first = screen
            .ensure(client(DUO, (2670, 1878)), "", None, None)
            .unwrap();
        let outer = DisplayProfile {
            width_px: 2034,
            height_px: 1398,
            refresh_hz: 60,
            hidpi: true,
        };
        let second = screen
            .ensure(client(DUO, (2670, 1878)), "", Some(outer), None)
            .unwrap();
        assert_ne!(second.id, first.id);
        assert_eq!(second.profile, outer);
        assert_eq!(screen.manager.ops[1], Op::Remove(first.id));
        assert!(matches!(screen.manager.ops[2], Op::Create(_)));
        assert_eq!(screen.manager.online, [second]);
    }

    #[test]
    fn another_device_replaces_the_display_and_release_removes_it() {
        let mut screen = SecondScreen::new(FakeDisplays::default());
        let duo = screen
            .ensure(client(DUO, (2670, 1878)), "", None, None)
            .unwrap();
        let ipad = screen
            .ensure(client(7, (1668, 2420)), "iPad", None, None)
            .unwrap();
        assert_ne!(duo.id, ipad.id);
        assert_eq!(screen.manager.ops[1], Op::Remove(duo.id));
        assert_eq!(screen.manager.online, [ipad]);
        screen.release().unwrap();
        assert!(screen.manager.online.is_empty());
        assert!(screen.active().is_none());
        // Releasing twice does nothing.
        screen.release().unwrap();
        assert_eq!(screen.manager.ops.len(), 4);
    }

    #[test]
    fn failures_are_reported_and_leave_nothing_active() {
        let mut screen = SecondScreen::new(FakeDisplays {
            fail_create: Some(DisplayError::Unavailable("no CGVirtualDisplay".into())),
            ..Default::default()
        });
        assert!(matches!(
            screen.ensure(client(DUO, (2670, 1878)), "", None, None),
            Err(DisplayError::Unavailable(_))
        ));
        assert!(screen.active().is_none());

        let mut screen = SecondScreen::new(FakeDisplays {
            fail_remove: true,
            ..Default::default()
        });
        let display = screen
            .ensure(client(DUO, (2670, 1878)), "", None, None)
            .unwrap();
        assert_eq!(screen.release(), Err(DisplayError::StillOnline(display.id)));
        assert!(
            screen.active().is_none(),
            "forgotten even when removal fails"
        );
        // A failed removal while switching devices stops the switch.
        let mut screen = SecondScreen::new(FakeDisplays {
            fail_remove: true,
            ..Default::default()
        });
        screen
            .ensure(client(DUO, (2670, 1878)), "", None, None)
            .unwrap();
        assert!(screen
            .ensure(client(7, (1668, 2420)), "", None, None)
            .is_err());
    }

    const GRACE: Duration = Duration::from_secs(60);
    const IPAD: u64 = 7;

    fn live(client: ClientScreen) -> LiveClient {
        LiveClient {
            client,
            device_name: "Duo".into(),
            saved: None,
            side: None,
            size: None,
        }
    }

    /// A capture pass that saw `device`.
    fn saw(device: Option<&ClientScreen>, grace: Duration) -> Want {
        Want {
            enabled: true,
            grace,
            device: device.map(|client| client.device_id),
        }
    }

    /// One owner turn: the live session, a request, the display answered,
    /// then any first-time save.
    fn turn(
        keeper: &mut Keeper<FakeDisplays>,
        live: Option<&LiveClient>,
        want: Want,
        now: Instant,
    ) -> Result<Option<VirtualDisplay>, DisplayError> {
        let answer = keeper.serve(live, Some(want), now).unwrap();
        keeper.save_first_profile(live, now);
        answer
    }

    fn removals(keeper: &Keeper<FakeDisplays>) -> usize {
        keeper
            .screen
            .manager
            .ops
            .iter()
            .filter(|op| matches!(op, Op::Remove(_)))
            .count()
    }

    #[test]
    fn a_connected_clients_display_never_expires_even_with_grace_0() {
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays::default());
        let duo = live(client(DUO, (2670, 1878)));
        let display = turn(
            &mut keeper,
            Some(&duo),
            saw(Some(&duo.client), Duration::ZERO),
            start,
        )
        .unwrap()
        .unwrap();
        assert_eq!(keeper.expires_at(), None);
        // Connected: capture passes that saw no client, at any time, keep it.
        for hours in [0, 1, 24, 240] {
            let at = start + Duration::from_secs(hours * 3600);
            assert_eq!(
                turn(&mut keeper, Some(&duo), saw(None, Duration::ZERO), at),
                Ok(Some(display))
            );
        }
        assert_eq!(removals(&keeper), 0);
        // Grace 0 means the minimum, counted from the session's end.
        let gone = start + Duration::from_secs(900_000);
        keeper.serve(None, None, gone);
        assert_eq!(keeper.expires_at(), Some(gone + MIN_GRACE));
    }

    #[test]
    fn a_long_gap_between_generations_keeps_a_connected_clients_display() {
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays::default());
        let duo = live(client(DUO, (2670, 1878)));
        let grace = Duration::from_secs(5);
        let display = turn(
            &mut keeper,
            Some(&duo),
            saw(Some(&duo.client), grace),
            start,
        )
        .unwrap()
        .unwrap();
        // No capture pass for 30 s; the owner's timer sees the session up.
        for second in 1..=30 {
            keeper.serve(Some(&duo), None, start + Duration::from_secs(second));
        }
        let back = start + Duration::from_secs(30);
        assert_eq!(
            turn(&mut keeper, Some(&duo), saw(Some(&duo.client), grace), back),
            Ok(Some(display))
        );
        assert_eq!(removals(&keeper), 0);
        // The session ends: removed once the grace period has passed.
        let gone = back + Duration::from_secs(1);
        keeper.serve(None, None, gone);
        keeper.serve(None, None, gone + grace - Duration::from_millis(1));
        assert_eq!(removals(&keeper), 0);
        keeper.serve(None, None, gone + grace);
        assert_eq!(removals(&keeper), 1);
    }

    #[test]
    fn grace_counts_from_the_sessions_end_and_then_removes_the_display() {
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays::default());
        let duo = live(client(DUO, (2670, 1878)));
        let display = turn(
            &mut keeper,
            Some(&duo),
            saw(Some(&duo.client), GRACE),
            start,
        )
        .unwrap()
        .unwrap();
        let gone = start + Duration::from_secs(600);
        keeper.serve(None, None, gone);
        assert_eq!(keeper.expires_at(), Some(gone + GRACE));
        // During grace, capture keeps the kept display; later turns do not
        // move the start.
        assert_eq!(
            turn(
                &mut keeper,
                None,
                saw(None, GRACE),
                gone + Duration::from_secs(30)
            ),
            Ok(Some(display))
        );
        assert_eq!(keeper.expires_at(), Some(gone + GRACE));
        keeper.serve(None, None, gone + GRACE - Duration::from_millis(1));
        assert_eq!(removals(&keeper), 0);
        keeper.serve(None, None, gone + GRACE);
        assert_eq!(removals(&keeper), 1);
        assert!(keeper.screen.manager.online.is_empty());
        assert_eq!(keeper.expires_at(), None);
        assert_eq!(
            turn(&mut keeper, None, saw(None, GRACE), gone + GRACE * 2),
            Ok(None)
        );
    }

    #[test]
    fn a_reconnect_just_before_expiry_keeps_the_same_display() {
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays::default());
        let duo = live(client(DUO, (2670, 1878)));
        let display = turn(
            &mut keeper,
            Some(&duo),
            saw(Some(&duo.client), GRACE),
            start,
        )
        .unwrap()
        .unwrap();
        let gone = start + Duration::from_secs(5);
        for second in 0..60 {
            let at = gone + Duration::from_secs(second);
            assert_eq!(
                turn(&mut keeper, None, saw(None, GRACE), at),
                Ok(Some(display))
            );
        }
        let back = gone + GRACE - Duration::from_millis(1);
        assert_eq!(
            turn(&mut keeper, Some(&duo), saw(Some(&duo.client), GRACE), back),
            Ok(Some(display))
        );
        assert_eq!(keeper.expires_at(), None, "connected again: disarmed");
        keeper.serve(Some(&duo), None, gone + GRACE * 2);
        assert_eq!(removals(&keeper), 0);
        assert_eq!(
            keeper.screen.manager.ops.len(),
            1,
            "one create, nothing else"
        );
    }

    #[test]
    fn a_stale_request_cannot_remove_a_reconnected_clients_display() {
        // Round 4: a pass that saw no client reaches the owner at the
        // deadline, after the client reconnected.
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays::default());
        let duo = live(client(DUO, (2670, 1878)));
        let grace = Duration::from_secs(5);
        let display = turn(
            &mut keeper,
            Some(&duo),
            saw(Some(&duo.client), grace),
            start,
        )
        .unwrap()
        .unwrap();
        let gone = start + Duration::from_secs(10);
        keeper.serve(None, None, gone);
        let stale = saw(None, grace);
        assert_eq!(
            turn(&mut keeper, Some(&duo), stale, gone + grace),
            Ok(Some(display))
        );
        assert_eq!(removals(&keeper), 0);
        assert_eq!(keeper.expires_at(), None);
        // Without the reconnect, the live state expires it at the deadline.
        let mut keeper = Keeper::new(FakeDisplays::default());
        turn(
            &mut keeper,
            Some(&duo),
            saw(Some(&duo.client), grace),
            start,
        )
        .unwrap();
        keeper.serve(None, None, gone);
        assert_eq!(
            turn(&mut keeper, None, saw(None, grace), gone + grace),
            Ok(None)
        );
        assert_eq!(removals(&keeper), 1);
    }

    #[test]
    fn a_stale_request_for_another_device_cannot_replace_the_live_clients_display() {
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays::default());
        let b = live(client(DUO, (2670, 1878)));
        let a = live(client(IPAD, (1668, 2420)));
        let grace = Duration::from_secs(60);
        let display = turn(&mut keeper, Some(&b), saw(Some(&b.client), grace), start)
            .unwrap()
            .unwrap();
        // 1. B's session ends; its display is kept during grace.
        let t = start + Duration::from_secs(10);
        keeper.serve(None, None, t);
        // 2. A connects briefly, and a capture pass snapshots A.
        let stale = saw(Some(&a.client), grace);
        // 3. A disconnects and B reconnects before that request arrives.
        // 4. It arrives with B live: nothing changes, B keeps its display.
        let answer = keeper.serve(Some(&b), Some(stale), t + Duration::from_secs(2));
        assert_eq!(answer, Some(Ok(Some(display))));
        assert_eq!(
            keeper.screen.manager.ops.len(),
            1,
            "no create, remove or change"
        );
        // B's next pass gets the same display.
        assert_eq!(
            turn(
                &mut keeper,
                Some(&b),
                saw(Some(&b.client), grace),
                t + Duration::from_secs(3)
            ),
            Ok(Some(display))
        );
        assert_eq!(keeper.screen.manager.ops.len(), 1);
    }

    #[test]
    fn a_real_device_switch_replaces_the_display_once() {
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays::default());
        let a = live(client(IPAD, (1668, 2420)));
        let b = live(client(DUO, (2670, 1878)));
        let first = turn(&mut keeper, Some(&a), saw(Some(&a.client), GRACE), start)
            .unwrap()
            .unwrap();
        // A's session ends, B's goes live. A pass that still saw A, or no
        // one, changes nothing: B has no display yet, so mirror meanwhile.
        let t = start + Duration::from_secs(5);
        assert_eq!(
            turn(&mut keeper, Some(&b), saw(Some(&a.client), GRACE), t),
            Ok(None)
        );
        assert_eq!(turn(&mut keeper, Some(&b), saw(None, GRACE), t), Ok(None));
        assert_eq!(keeper.screen.manager.ops.len(), 1);
        // B's own pass replaces A's display, once.
        let second = turn(&mut keeper, Some(&b), saw(Some(&b.client), GRACE), t)
            .unwrap()
            .unwrap();
        assert_ne!(second.id, first.id);
        assert_eq!(keeper.screen.manager.ops[1], Op::Remove(first.id));
        assert!(matches!(keeper.screen.manager.ops[2], Op::Create(_)));
        for _ in 0..3 {
            assert_eq!(
                turn(&mut keeper, Some(&b), saw(Some(&b.client), GRACE), t),
                Ok(Some(second))
            );
        }
        assert_eq!(keeper.screen.manager.ops.len(), 3, "replaced once");
        assert_eq!(keeper.screen.manager.online, [second]);
    }

    #[test]
    fn stale_requests_from_an_earlier_generation_never_change_anything() {
        let start = Instant::now();
        let a = live(client(IPAD, (1668, 2420)));
        let b = live(client(DUO, (2670, 1878)));
        let stale = [saw(Some(&a.client), GRACE), saw(None, GRACE)];
        // With nothing made yet, B live: no display is made for A or none.
        let mut keeper = Keeper::new(FakeDisplays::default());
        for want in stale.clone() {
            assert_eq!(turn(&mut keeper, Some(&b), want, start), Ok(None));
        }
        // With no session at all, a request that saw A makes nothing.
        assert_eq!(
            turn(&mut keeper, None, saw(Some(&a.client), GRACE), start),
            Ok(None)
        );
        assert!(keeper.screen.manager.ops.is_empty());
        // With B's display live, nothing removes, replaces or changes it.
        let display = turn(&mut keeper, Some(&b), saw(Some(&b.client), GRACE), start)
            .unwrap()
            .unwrap();
        for want in stale {
            for seconds in [0, 30, 3600] {
                let at = start + Duration::from_secs(seconds);
                assert_eq!(
                    turn(&mut keeper, Some(&b), want.clone(), at),
                    Ok(Some(display))
                );
            }
        }
        assert_eq!(keeper.screen.manager.ops.len(), 1);
    }

    #[test]
    fn a_saved_profile_of_another_size_for_the_live_device_replaces_its_display() {
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays::default());
        let mut duo = live(client(DUO, (2670, 1878)));
        let first = turn(
            &mut keeper,
            Some(&duo),
            saw(Some(&duo.client), GRACE),
            start,
        )
        .unwrap()
        .unwrap();
        duo.saved = Some(DisplayProfile {
            width_px: 2034,
            height_px: 1398,
            refresh_hz: 120,
            hidpi: true,
        });
        let second = turn(
            &mut keeper,
            Some(&duo),
            saw(Some(&duo.client), GRACE),
            start,
        )
        .unwrap()
        .unwrap();
        assert_ne!(second.id, first.id);
        assert_eq!(removals(&keeper), 1);
        keeper.release().unwrap();
        assert_eq!(removals(&keeper), 2);
        assert!(keeper.screen.manager.online.is_empty());
    }

    /// The first-time profile saves a keeper made.
    type Saves = std::rc::Rc<std::cell::RefCell<Vec<(u64, DisplayProfile)>>>;

    /// A keeper that records the first-time profile saves it makes.
    fn recording() -> (Keeper<FakeDisplays>, Saves) {
        let saves = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = saves.clone();
        let keeper = Keeper::new(FakeDisplays::default())
            .saving_first_profiles(move |device, profile| log.borrow_mut().push((device, profile)));
        (keeper, saves)
    }

    #[test]
    fn only_a_new_devices_own_request_saves_a_profile_and_only_its_default() {
        let start = Instant::now();
        let (mut keeper, saves) = recording();
        let mut b = live(client(DUO, (1398, 2034)));
        let a = live(client(IPAD, (1668, 2420)));
        // Passes that do not match B's live session save nothing.
        turn(&mut keeper, Some(&b), saw(None, GRACE), start).unwrap();
        turn(&mut keeper, Some(&b), saw(Some(&a.client), GRACE), start).unwrap();
        turn(&mut keeper, None, saw(Some(&b.client), GRACE), start).unwrap();
        assert!(saves.borrow().is_empty());
        // B's own first pass saves its default, the inner size.
        let display = turn(&mut keeper, Some(&b), saw(Some(&b.client), GRACE), start)
            .unwrap()
            .unwrap();
        assert_eq!(*saves.borrow(), [(DUO, display.profile)]);
        assert_eq!(
            (display.profile.width_px, display.profile.height_px),
            (2670, 1878)
        );
        // From then on the store has it: nothing more is saved, by matching
        // passes, stale ones, or idle ones during grace.
        b.saved = Some(display.profile);
        turn(&mut keeper, Some(&b), saw(Some(&b.client), GRACE), start).unwrap();
        turn(&mut keeper, Some(&b), saw(Some(&a.client), GRACE), start).unwrap();
        keeper.serve(None, None, start + Duration::from_secs(1));
        assert_eq!(
            turn(
                &mut keeper,
                None,
                saw(None, GRACE),
                start + Duration::from_secs(2)
            ),
            Ok(Some(display))
        );
        assert_eq!(saves.borrow().len(), 1);
    }

    #[test]
    fn a_first_save_that_did_not_happen_is_retried_every_save_retry_until_saved() {
        let start = Instant::now();
        // The store's lock is busy: every attempt is recorded, none saves.
        let (mut keeper, attempts) = recording();
        let mut b = live(client(DUO, (1398, 2034)));
        let a = live(client(IPAD, (1668, 2420)));
        let display = turn(&mut keeper, Some(&b), saw(Some(&b.client), GRACE), start)
            .unwrap()
            .unwrap();
        assert_eq!(*attempts.borrow(), [(DUO, display.profile)]);
        // Passes and idle turns within SAVE_RETRY answer as before and try
        // nothing more.
        for ms in [1, 100, 2_000, 4_999] {
            let t = start + Duration::from_millis(ms);
            assert_eq!(
                turn(&mut keeper, Some(&b), saw(Some(&b.client), GRACE), t),
                Ok(Some(display))
            );
            keeper.serve(Some(&b), None, t);
            keeper.save_first_profile(Some(&b), t);
        }
        assert_eq!(attempts.borrow().len(), 1);
        // The owner's next turn after SAVE_RETRY tries again, even an idle
        // one or one answering a stale request.
        let t = start + SAVE_RETRY;
        assert_eq!(
            turn(&mut keeper, Some(&b), saw(Some(&a.client), GRACE), t),
            Ok(Some(display))
        );
        assert_eq!(attempts.borrow().len(), 2);
        keeper.serve(Some(&b), None, t + SAVE_RETRY);
        keeper.save_first_profile(Some(&b), t + SAVE_RETRY);
        assert_eq!(attempts.borrow().len(), 3);
        // Not while the session is gone; nor once the store has a profile.
        let later = t + SAVE_RETRY * 3;
        keeper.serve(None, None, later);
        keeper.save_first_profile(None, later);
        assert_eq!(attempts.borrow().len(), 3);
        b.saved = Some(display.profile);
        for n in 4..8 {
            turn(
                &mut keeper,
                Some(&b),
                saw(Some(&b.client), GRACE),
                start + SAVE_RETRY * n,
            )
            .unwrap();
        }
        assert_eq!(attempts.borrow().len(), 3);
        assert_eq!(keeper.screen.manager.ops.len(), 1, "one display throughout");
    }

    #[test]
    fn another_live_device_drops_a_first_save_that_did_not_happen() {
        let start = Instant::now();
        let (mut keeper, attempts) = recording();
        let b = live(client(DUO, (1398, 2034)));
        let a = live(client(IPAD, (1668, 2420)));
        turn(&mut keeper, Some(&b), saw(Some(&b.client), GRACE), start).unwrap();
        // A takes over, with a saved profile: B's save is not tried for it.
        let a = LiveClient {
            saved: Some(profile_for(a.client, None)),
            ..a
        };
        let t = start + SAVE_RETRY;
        turn(&mut keeper, Some(&a), saw(Some(&b.client), GRACE), t).unwrap();
        keeper.serve(Some(&a), None, t + SAVE_RETRY);
        keeper.save_first_profile(Some(&a), t + SAVE_RETRY);
        assert_eq!(attempts.borrow().len(), 1);
    }

    #[test]
    fn an_edited_profile_survives_a_stale_request_and_applies_on_the_next_matching_pass() {
        let start = Instant::now();
        let (mut keeper, saves) = recording();
        let inner = profile_for(client(DUO, (2670, 1878)), None);
        let mut b = LiveClient {
            saved: Some(inner),
            ..live(client(DUO, (2670, 1878)))
        };
        let a = live(client(IPAD, (1668, 2420)));
        let first = turn(&mut keeper, Some(&b), saw(Some(&b.client), GRACE), start)
            .unwrap()
            .unwrap();
        // B's saved profile is edited to the outer size; a stale A request
        // reaches the owner first and gets B's display, unchanged.
        let outer = DisplayProfile {
            width_px: 2034,
            height_px: 1398,
            ..inner
        };
        b.saved = Some(outer);
        let t = start + Duration::from_secs(1);
        assert_eq!(
            turn(&mut keeper, Some(&b), saw(Some(&a.client), GRACE), t),
            Ok(Some(first))
        );
        assert_eq!(keeper.screen.manager.ops.len(), 1);
        // B's next own pass recreates at the edited size, once.
        let second = turn(&mut keeper, Some(&b), saw(Some(&b.client), GRACE), t)
            .unwrap()
            .unwrap();
        assert_eq!(second.profile, outer);
        assert_eq!(keeper.screen.manager.ops[1], Op::Remove(first.id));
        assert_eq!(
            turn(&mut keeper, Some(&b), saw(Some(&b.client), GRACE), t),
            Ok(Some(second))
        );
        assert_eq!(keeper.screen.manager.ops.len(), 3);
        assert!(
            saves.borrow().is_empty(),
            "a saved profile is never written"
        );
    }

    #[test]
    fn turning_second_screen_off_removes_the_display_at_once() {
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays::default());
        let duo = live(client(DUO, (2670, 1878)));
        turn(
            &mut keeper,
            Some(&duo),
            saw(Some(&duo.client), GRACE),
            start,
        )
        .unwrap();
        let off = Want {
            enabled: false,
            ..saw(Some(&duo.client), GRACE)
        };
        assert_eq!(turn(&mut keeper, Some(&duo), off.clone(), start), Ok(None));
        assert_eq!(removals(&keeper), 1);
        assert_eq!(turn(&mut keeper, Some(&duo), off, start), Ok(None));
        assert_eq!(removals(&keeper), 1);
    }

    fn creates(keeper: &Keeper<FakeDisplays>) -> usize {
        let ops = &keeper.screen.manager.ops;
        ops.iter().filter(|op| matches!(op, Op::Create(_))).count()
    }

    /// Asks every 50 ms for `during`, as capture does, and returns when a
    /// display was made or tried, in milliseconds.
    fn ask_for(
        keeper: &mut Keeper<FakeDisplays>,
        duo: &LiveClient,
        start: Instant,
        during: Duration,
    ) -> (Vec<u64>, Result<Option<VirtualDisplay>, DisplayError>) {
        let (mut made, mut last) = (Vec::new(), Ok(None));
        let mut before = creates(keeper);
        for ms in (0..during.as_millis() as u64).step_by(50) {
            let now = start + Duration::from_millis(ms);
            last = turn(keeper, Some(duo), saw(Some(&duo.client), GRACE), now);
            if creates(keeper) > before {
                before = creates(keeper);
                made.push(ms);
            }
        }
        (made, last)
    }

    #[test]
    fn a_display_that_cannot_be_made_is_tried_four_times_and_then_left_alone() {
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays {
            fail_create: Some(DisplayError::NotOnline(9)),
            ..Default::default()
        });
        let duo = live(client(DUO, (2670, 1878)));
        let first = turn(
            &mut keeper,
            Some(&duo),
            saw(Some(&duo.client), GRACE),
            start,
        );
        assert_eq!(
            first,
            Err(DisplayError::Retrying(Box::new(DisplayError::NotOnline(9))))
        );
        let (made, last) = ask_for(&mut keeper, &duo, start, Duration::from_secs(600));
        let mut waited = 0;
        for (at, pause) in made.iter().zip([2_000, 5_000, 15_000]) {
            assert!((pause..pause + 1_000).contains(&(at - waited)), "{made:?}");
            waited = *at;
        }
        assert_eq!(made.len(), 3);
        assert_eq!(last, Err(DisplayError::NotOnline(9)));

        // Until the user asks again.
        keeper.try_again();
        keeper.screen.manager.fail_create = None;
        let later = start + Duration::from_secs(600);
        let (made, last) = ask_for(&mut keeper, &duo, later, Duration::from_secs(60));
        assert_eq!(made, [0]);
        assert!(matches!(last, Ok(Some(_))));
    }

    #[test]
    fn a_device_that_comes_back_and_another_one_start_the_tries_afresh() {
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays {
            fail_create: Some(DisplayError::NotOnline(9)),
            ..Default::default()
        });
        let duo = live(client(DUO, (2670, 1878)));
        let ipad = live(client(IPAD, (1668, 2420)));
        let minute = Duration::from_secs(60);
        let tries = |keeper: &mut Keeper<FakeDisplays>, device, from: u32| {
            ask_for(keeper, device, start + minute * from, minute)
                .0
                .len()
        };
        assert_eq!(tries(&mut keeper, &duo, 0), 4);
        // Gone for a moment, it is the same visit.
        keeper.serve(None, None, start + minute);
        assert_eq!(tries(&mut keeper, &duo, 1), 0);
        keeper.serve(None, None, start + minute * 2);
        assert_eq!(tries(&mut keeper, &duo, 3), 4);
        // The hour is used up, for every device, until the user asks.
        assert_eq!(tries(&mut keeper, &ipad, 4), 0);
        keeper.serve(None, None, start + minute * 5);
        assert_eq!(tries(&mut keeper, &duo, 7), 0);
        keeper.try_again();
        assert_eq!(tries(&mut keeper, &duo, 8), 4);
        // Another device, once there is room again.
        assert_eq!(tries(&mut keeper, &ipad, 69), 4);
    }

    /// Each try can make every screen of the Mac blink, so whatever goes
    /// wrong, an hour of it has two rounds of four.
    #[test]
    fn the_screens_never_blink_for_hours() {
        let start = Instant::now();
        let duo = live(client(DUO, (2670, 1878)));
        let hour =
            |keeper: &mut Keeper<FakeDisplays>,
             each: &mut dyn FnMut(&mut Keeper<FakeDisplays>, u64) -> bool| {
                for s in 0..3600 {
                    let now = start + Duration::from_secs(s);
                    if each(keeper, s) {
                        let _ = turn(keeper, Some(&duo), saw(Some(&duo.client), GRACE), now);
                    } else {
                        keeper.serve(None, None, now);
                    }
                }
                creates(keeper)
            };
        // The connection breaks off for a second, again and again.
        for every in [20, 40, 120] {
            let mut keeper = Keeper::new(FakeDisplays {
                fail_create: Some(DisplayError::NotOnline(9)),
                ..Default::default()
            });
            let made = hour(&mut keeper, &mut |_, s| s % every != every - 1);
            assert_eq!(made, 4, "a break every {every} s");
        }
        // macOS takes the display away each time it has stood for a while.
        for stands in [30, 61, 65] {
            let mut keeper = Keeper::new(FakeDisplays::default());
            let mut up = None;
            let made = hour(&mut keeper, &mut |keeper, s| {
                let online = &mut keeper.screen.manager.online;
                if online.is_empty() {
                    up = None;
                } else if s - *up.get_or_insert(s) >= stands {
                    online.clear();
                }
                true
            });
            assert!(made <= MOST_IN_AN_HOUR, "{made} for {stands} s");
            assert!(made >= 4, "{made} for {stands} s");
        }
    }

    #[test]
    fn a_display_macos_took_away_is_made_again_within_the_same_limits() {
        let start = Instant::now();
        let mut keeper = Keeper::new(FakeDisplays::default());
        let duo = live(client(DUO, (2670, 1878)));
        let want = || saw(Some(&duo.client), GRACE);
        let mut at = start;
        // Taken away a second after it is up, again and again.
        let mut pauses = Vec::new();
        let gone = loop {
            let Ok(Some(display)) = turn(&mut keeper, Some(&duo), want(), at) else {
                panic!("it was made")
            };
            at += Duration::from_secs(1);
            keeper.screen.manager.online.clear();
            let lost = turn(&mut keeper, Some(&duo), want(), at);
            let gone = DisplayError::TakenAway(display.id);
            if lost == Err(gone.clone()) {
                break gone;
            }
            assert_eq!(lost, Err(DisplayError::Retrying(Box::new(gone))));
            let from = at;
            while turn(&mut keeper, Some(&duo), want(), at).is_err() {
                at += Duration::from_millis(100);
            }
            pauses.push(at - from);
        };
        assert_eq!(pauses, MAKE_PAUSES);
        at += Duration::from_secs(600);
        assert_eq!(turn(&mut keeper, Some(&duo), want(), at), Err(gone));
        assert_eq!(creates(&keeper), 4);

        // One that stood for a while was fine: it gets every try again.
        keeper.try_again();
        turn(&mut keeper, Some(&duo), want(), at).unwrap();
        for _ in 0..6 {
            at += STEADY;
            keeper.screen.manager.online.clear();
            assert!(turn(&mut keeper, Some(&duo), want(), at).is_err());
            at += MAKE_PAUSES[0];
            assert!(turn(&mut keeper, Some(&duo), want(), at).is_ok());
        }
    }

    /// What macOS does while the screens settle: the display is back where
    /// it had it, a moment after the move.
    fn macos_moves_it(keeper: &mut Keeper<FakeDisplays>, side: Side) {
        keeper.screen.manager.move_to(side.into()).unwrap();
    }

    #[test]
    fn a_side_macos_undoes_while_the_screens_settle_is_given_again() {
        let duo = on(Side::Left, client(DUO, (2670, 1878)));
        let mut keeper = Keeper::new(FakeDisplays::default());
        let mut at = Instant::now();
        turn(&mut keeper, Some(&duo), saw(Some(&duo.client), GRACE), at).unwrap();
        for settles in &SETTLES[..2] {
            assert!(keeper.placing());
            macos_moves_it(&mut keeper, Side::Right);
            at += *settles;
            // The owner's own turn is enough; no capture has to run.
            keeper.serve(Some(&duo), None, at);
            assert_eq!(side_of(*keeper.screen.active().unwrap()), Some(Side::Left));
        }
        at += SETTLES[2];
        keeper.serve(Some(&duo), None, at);
        assert!(!keeper.placing(), "it stayed");

        // From here only the user moves it, in System Settings too.
        macos_moves_it(&mut keeper, Side::Below);
        for _ in 0..100 {
            at += Duration::from_secs(1);
            turn(&mut keeper, Some(&duo), saw(Some(&duo.client), GRACE), at).unwrap();
        }
        assert_eq!(side_of(*keeper.screen.active().unwrap()), Some(Side::Below));
    }

    const NORMAL: (u32, u32) = (2002, 1408);
    const BIGGER: (u32, u32) = (1334, 938);

    fn at_size(size: (u32, u32)) -> LiveClient {
        LiveClient {
            size: Some(size),
            ..live(client(DUO, (2670, 1878)))
        }
    }

    type Kept = Rc<RefCell<Vec<(u32, u32)>>>;

    /// A keeper that notes the sizes it is to keep, each display starting in
    /// the size macOS has given one before: a point for each pixel.
    fn sized(displays: FakeDisplays) -> (Keeper<FakeDisplays>, Kept) {
        let kept = Rc::new(RefCell::new(Vec::new()));
        let log = kept.clone();
        let displays = FakeDisplays {
            starts_in: Some((2670, 1878)),
            ..displays
        };
        let keeper = Keeper::new(displays).keeping_sizes(move |device, size| {
            assert_eq!(device, DUO);
            log.borrow_mut().push(size);
        });
        (keeper, kept)
    }

    /// Turns of the owner and capture, one a second, for `seconds`.
    fn run(keeper: &mut Keeper<FakeDisplays>, live: &LiveClient, at: &mut Instant, seconds: u32) {
        for _ in 0..seconds {
            *at += Duration::from_secs(1);
            let _ = turn(keeper, Some(live), saw(Some(&live.client), GRACE), *at);
        }
    }

    fn shown(keeper: &Keeper<FakeDisplays>) -> (u32, u32) {
        size_of(keeper.screen.manager.online[0].bounds)
    }

    /// In macOS' display settings, or macOS itself.
    fn resize(keeper: &mut Keeper<FakeDisplays>, size: (u32, u32)) {
        let bounds = &mut keeper.screen.manager.online[0].bounds;
        (bounds.width, bounds.height) = (size.0.into(), size.1.into());
    }

    #[test]
    fn a_new_display_gets_its_size_whatever_macos_starts_it_in() {
        let (mut keeper, kept) = sized(FakeDisplays::default());
        let duo = at_size(NORMAL);
        let mut at = Instant::now();
        let first = turn(&mut keeper, Some(&duo), saw(Some(&duo.client), GRACE), at);
        assert_eq!(size_of(first.unwrap().unwrap().bounds), NORMAL);
        let [Op::Create(spec)] = &keeper.screen.manager.ops[..] else {
            panic!("one display")
        };
        assert_eq!(spec.sizes, [NORMAL, (2670, 1878), BIGGER]);
        // macOS puts it back while the screens settle.
        resize(&mut keeper, (2670, 1878));
        assert!(keeper.placing());
        run(&mut keeper, &duo, &mut at, 5);
        assert_eq!(shown(&keeper), NORMAL);
        assert!(!keeper.placing());

        // Another size in the app: the same display, at once.
        turn(
            &mut keeper,
            Some(&at_size(BIGGER)),
            saw(Some(&duo.client), GRACE),
            at,
        )
        .unwrap();
        assert_eq!(shown(&keeper), BIGGER);
        run(&mut keeper, &at_size(BIGGER), &mut at, 30);
        assert_eq!(keeper.screen.manager.ops.len(), 1);
        assert!(kept.borrow().is_empty(), "nobody was in System Settings");
    }

    #[test]
    fn a_size_from_system_settings_stays_and_one_macos_made_does_not() {
        let (mut keeper, kept) = sized(FakeDisplays::default());
        let mut at = Instant::now();
        run(&mut keeper, &at_size(NORMAL), &mut at, 10);
        resize(&mut keeper, BIGGER);
        run(&mut keeper, &at_size(NORMAL), &mut at, 1);
        assert_eq!(*kept.borrow(), [BIGGER]);
        // Kept, it is the device's size.
        run(&mut keeper, &at_size(BIGGER), &mut at, 30);
        assert_eq!(shown(&keeper), BIGGER);
        // A device whose choice can't be kept still has it.
        resize(&mut keeper, (2670, 1878));
        run(&mut keeper, &at_size(BIGGER), &mut at, 30);
        assert_eq!(shown(&keeper), (2670, 1878));

        // Another screen is plugged in, and macOS has its own idea.
        kept.borrow_mut().clear();
        resize(&mut keeper, BIGGER);
        keeper.screen.manager.another = true;
        run(&mut keeper, &at_size(NORMAL), &mut at, 5);
        assert_eq!(shown(&keeper), NORMAL);
        assert!(kept.borrow().is_empty());
        assert_eq!(keeper.screen.manager.ops.len(), 1);
    }

    /// Going through the sizes while the display is still being put in place
    /// keeps that display: each size gets its own tries.
    #[test]
    fn sizes_chosen_in_quick_succession_keep_the_display() {
        let (mut keeper, _) = sized(FakeDisplays::default());
        let mut at = Instant::now();
        for size in [NORMAL, BIGGER, (2670, 1878), NORMAL] {
            run(&mut keeper, &at_size(size), &mut at, 2);
            assert_eq!(shown(&keeper), size);
        }
        assert_eq!(keeper.screen.manager.ops.len(), 1);
    }

    #[test]
    fn a_size_macos_refuses_gets_a_display_of_its_own_once() {
        let (mut keeper, _) = sized(FakeDisplays {
            refuses_sizes: true,
            recreate_on_change: true,
            ..Default::default()
        });
        let mut at = Instant::now();
        run(&mut keeper, &at_size(NORMAL), &mut at, 60);
        assert_eq!(shown(&keeper), NORMAL);
        assert_eq!(keeper.screen.manager.ops.len(), 2, "one more display");
        let offered = |keeper: &Keeper<FakeDisplays>| {
            let displays = &keeper.screen.manager;
            displays.sizes[&displays.online[0].id].clone()
        };
        assert_eq!(offered(&keeper), [NORMAL]);
        // So does the next one, without asking for it in vain first.
        run(&mut keeper, &at_size(BIGGER), &mut at, 1);
        assert_eq!((shown(&keeper), offered(&keeper)), (BIGGER, vec![BIGGER]));

        // Not even that one has its size: it is left alone.
        keeper.release().unwrap();
        keeper.screen.manager.ops.clear();
        let turn_away = |keeper: &mut Keeper<FakeDisplays>| resize(keeper, (1920, 1080));
        for _ in 0..60 {
            run(&mut keeper, &at_size(NORMAL), &mut at, 1);
            turn_away(&mut keeper);
        }
        assert_eq!(keeper.screen.manager.ops.len(), 2);
    }

    #[test]
    fn a_display_macos_refuses_is_tried_again_without_retina() {
        let (mut keeper, _) = sized(FakeDisplays {
            fail_create: Some(DisplayError::NotOnline(9)),
            ..Default::default()
        });
        let mut at = Instant::now();
        run(&mut keeper, &at_size(NORMAL), &mut at, 4);
        keeper.screen.manager.fail_create = None;
        run(&mut keeper, &at_size(NORMAL), &mut at, 60);
        let kinds: Vec<_> = keeper
            .screen
            .manager
            .ops
            .iter()
            .map(|op| match op {
                Op::Create(spec) => (spec.plain, spec.sizes.len()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(kinds, [(false, 3), (true, 1), (false, 3)]);
        assert_eq!(shown(&keeper), NORMAL);
    }

    #[test]
    fn a_side_macos_keeps_refusing_is_given_up() {
        let duo = on(Side::Left, client(DUO, (2670, 1878)));
        let mut keeper = Keeper::new(FakeDisplays {
            refuses_moves: true,
            ..Default::default()
        });
        let mut at = Instant::now();
        for _ in 0..30 {
            at += Duration::from_secs(1);
            turn(&mut keeper, Some(&duo), saw(Some(&duo.client), GRACE), at).unwrap();
        }
        assert!(!keeper.placing());
        // Not even once macOS would take it.
        keeper.screen.manager.refuses_moves = false;
        at += Duration::from_secs(1);
        turn(&mut keeper, Some(&duo), saw(Some(&duo.client), GRACE), at).unwrap();
        assert_eq!(side_of(*keeper.screen.active().unwrap()), Some(Side::Right));
    }

    #[test]
    fn serials_are_stable_and_never_zero() {
        assert_eq!(serial_for(DUO), serial_for(DUO));
        assert_ne!(serial_for(DUO), serial_for(DUO + 1));
        assert_eq!(serial_for(0), 1);
        assert_eq!(serial_for(0x0000_0001_0000_0001), 1);
        assert_eq!(display_name("  "), "EternalMonitor");
    }

    fn on(side: Side, client: ClientScreen) -> LiveClient {
        LiveClient {
            side: Some(side.into()),
            ..live(client)
        }
    }

    /// The side of the main display a display stands on.
    fn side_of(display: VirtualDisplay) -> Option<Side> {
        let mut displays = FakeDisplays {
            online: vec![display],
            ..Default::default()
        };
        let (screens, _) = crate::arrangement::Displays::read(&mut displays)?;
        crate::arrangement::side_now(&screens)
    }

    /// The device goes, its display goes with it, and the next one is back
    /// on the side the user chose, wherever macOS puts a new one.
    #[test]
    fn a_device_comes_back_on_the_side_the_user_put_it() {
        let duo = client(DUO, (2670, 1878));
        let mut keeper = Keeper::new(FakeDisplays::default());
        let now = Instant::now();
        let mut ask = |live: &LiveClient| {
            keeper
                .serve(Some(live), Some(saw(Some(&duo), GRACE)), now)
                .unwrap()
                .unwrap()
                .unwrap()
        };
        assert_eq!(side_of(ask(&live(duo))), Some(Side::Right), "macOS' own");
        // Only a display that was just made is put anywhere: the user may
        // have moved this one in System Settings since.
        assert_eq!(side_of(ask(&on(Side::Left, duo))), Some(Side::Right));

        keeper.release().unwrap();
        for side in [Side::Left, Side::Above, Side::Below] {
            let mut keeper = Keeper::new(FakeDisplays::default());
            let display = keeper
                .serve(Some(&on(side, duo)), Some(saw(Some(&duo), GRACE)), now)
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(side_of(display), Some(side));
        }
    }

    /// Another refresh rate makes a new display on macOS, too.
    #[test]
    fn a_display_made_again_for_another_mode_stands_where_it_did() {
        let duo = client(DUO, (2670, 1878));
        let mut keeper = Keeper::new(FakeDisplays {
            recreate_on_change: true,
            ..Default::default()
        });
        let mut ask = |live: &LiveClient| {
            keeper
                .serve(Some(live), Some(saw(Some(&duo), GRACE)), Instant::now())
                .unwrap()
                .unwrap()
                .unwrap()
        };
        let first = ask(&on(Side::Above, duo));
        let second = ask(&LiveClient {
            saved: Some(DisplayProfile {
                refresh_hz: 60,
                ..first.profile
            }),
            ..on(Side::Above, duo)
        });
        assert_ne!(second.id, first.id);
        assert_eq!(side_of(second), Some(Side::Above));
    }

    #[test]
    fn only_the_live_device_s_display_moves() {
        let duo = client(DUO, (2670, 1878));
        let mut keeper = Keeper::new(FakeDisplays::default());
        assert_eq!(
            keeper.move_to(Side::Left, Some(&live(duo))),
            Err(NotMoved::NotExtended),
            "it has none yet"
        );
        let want = saw(Some(&duo), GRACE);
        keeper.serve(Some(&live(duo)), Some(want), Instant::now());
        for other in [None, Some(live(client(IPAD, (2420, 1668))))] {
            assert_eq!(
                keeper.move_to(Side::Left, other.as_ref()),
                Err(NotMoved::NotExtended)
            );
        }
        let screens = keeper.move_to(Side::Left, Some(&live(duo))).unwrap();
        assert_eq!(crate::arrangement::side_now(&screens), Some(Side::Left));
        assert_eq!(side_of(*keeper.screen.active().unwrap()), Some(Side::Left));
    }
}
