//! What the macOS app captures: a second screen for the client, or the main
//! display (`SettingsFile::mac_second_screen`, on by default). Until macOS
//! lets it, the client sees a sentence that says what to do
//! (`super::mac_message`), and macOS isn't asked: only the window does that.
//!
//! Second screen comes first. The capture loop asks [`Targets`] which
//! display to capture on every pass, so a client connecting, leaving, or
//! having its saved profile changed re-targets capture inside the running
//! generation: no pipeline restart, and nothing borrowed from the Windows
//! virtual display's state. While a client is connected (or within the
//! grace period after it left) the display owner keeps a virtual display
//! for it and capture follows it; otherwise, or if the virtual display
//! cannot be made, the main display is mirrored. With no client connected
//! nothing is captured, so macOS shows no recording sign.
//!
//! The display being streamed is where the client's input lands
//! (`crate::input::mac::sink::InputDisplay`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use objc2_core_graphics::{CGDisplayIsAsleep, CGMainDisplayID, CGPreflightScreenCaptureAccess};
use tracing::{info, warn};

use super::recovery::{
    note_capture_blocked, note_capture_resumed, CaptureBlock, CaptureUnavailable,
};
use super::sck::{
    CaptureFailure, DisplayChoice, StoppedByUser, Worker, HEARTBEAT_SLICE, LIST_POLL,
};
use super::FrameSlot;
use crate::control::SharedControl;
use crate::display_profile::{
    profile_for, ClientScreen, DisplayProfile, ProfileIo, ProfileStore, ProfileView,
};
use crate::input::mac::sink::InputDisplay;
use crate::settings::SettingsFile;
use crate::supervisor::Publisher;
use crate::vdd_settings::VddMode;
use crate::virtual_display::mac::CgVirtualDisplays;
use crate::virtual_display::owner::{not_answering, Asked, DisplayOwner, REPLY_TIMEOUT};
use crate::virtual_display::{
    size_of, DisplayError, LiveClient, SecondScreenStatus, VirtualDisplay, Want,
};

/// How long, in wall-clock time, a new display may take to appear in
/// ScreenCaptureKit's list before the main display is mirrored instead
/// (macOS 15.7 has been seen not to list a virtual display at all).
const LIST_WAIT: Duration = Duration::from_secs(4);
/// How often a display that was not listed is checked again.
const LIST_RECHECK: Duration = Duration::from_secs(5);
/// How long capture goes on after the last client left: one that comes right
/// back finds its picture running.
const LEFT_FOR: Duration = Duration::from_secs(5);

/// Whether ScreenCaptureKit offers a display. A call can block for many
/// seconds, so it runs on a [`Worker`], never the capture thread.
pub(crate) trait ContentLister: Send {
    fn is_listed(&self, display_id: u32) -> Result<bool, CaptureFailure>;
}

struct ScreenCaptureKitLister;

impl ContentLister for ScreenCaptureKitLister {
    fn is_listed(&self, display_id: u32) -> Result<bool, CaptureFailure> {
        super::sck::stream::display_listed(display_id)
    }
}

static OWNER: OnceLock<Option<DisplayOwner>> = OnceLock::new();

/// The process's display owner, started on first use. It follows the
/// transport's session in `shared`, which alone decides which device is
/// served and when a client is gone.
fn owner(shared: &SharedControl) -> Option<&'static DisplayOwner> {
    OWNER
        .get_or_init(|| {
            spawn_owner(
                CgVirtualDisplays::new,
                shared,
                ProfileStore::beside_settings(),
            )
            .map(|(owner, _)| owner)
            .inspect_err(|error| warn!(%error, "Could not start the display owner"))
            .ok()
        })
        .as_ref()
}

/// A display owner over `make`'s displays for the session in `shared`. Its
/// profiles go through a [`ProfileIo`] thread over `store`, so the owner
/// thread never touches the disk: it reads the published view and hands
/// first-time saves over.
fn spawn_owner<M, F>(
    make: F,
    shared: &SharedControl,
    store: ProfileStore,
) -> std::io::Result<(DisplayOwner, ProfileView)>
where
    M: crate::virtual_display::VirtualDisplayManager + 'static,
    F: FnOnce() -> Result<M, crate::virtual_display::DisplayError> + Send + 'static,
{
    let profiles = ProfileIo::spawn(store)?;
    let (view, live) = (profiles.view(), profiles.view());
    let (shared, sizes) = (shared.clone(), shared.clone());
    let owner = DisplayOwner::spawn(
        make,
        move || live_client(&shared, &live),
        move |device_id, profile| profiles.save_if_absent(device_id, profile),
        move |device_id, size| keep_size(&sizes, device_id, size),
    )?;
    Ok((owner, view))
}

/// Every change of the window's Second screen switch, numbered.
static SWITCH_REVISION: AtomicU64 = AtomicU64::new(0);

/// The last time the window asked for the display to go.
#[cfg(feature = "test-hooks")]
pub static SWITCHED_OFF: AtomicU64 = AtomicU64::new(0);

/// The window's switch changed; returns this change's revision.
pub fn second_screen_switched() -> u64 {
    SWITCH_REVISION.fetch_add(1, Ordering::SeqCst) + 1
}

/// The window's switch went off at `revision`: remove the display at once,
/// whether or not capture is running (a stopped stream has no capture pass
/// to do it). The owner applies it only if the switch hasn't changed since,
/// so a request that waited while the user switched back on, and a newer
/// display was made, leaves that display alone.
pub fn second_screen_switched_off(revision: u64) {
    #[cfg(feature = "test-hooks")]
    SWITCHED_OFF.store(revision, Ordering::SeqCst);
    if let Some(Some(owner)) = OWNER.get() {
        switched_off(owner, &SWITCH_REVISION, revision);
    }
}

fn switched_off(owner: &DisplayOwner, revisions: &'static AtomicU64, revision: u64) {
    if let Err(error) = owner.off_if_current(move || revisions.load(Ordering::SeqCst) == revision) {
        warn!(%error, "The second-screen display did not go away");
    }
}

/// Streaming is over (Stop, or the supervisor giving up): the display goes
/// at once rather than after the grace period. With the transport down no
/// device can come back within it, and a display nobody sees would keep the
/// user's windows on it. Starting again makes a new one, which macOS puts
/// back where the user arranged it. The supervisor doesn't call this for an
/// automatic restart, which keeps the display and the windows on it.
pub fn stream_stopped() {
    if let Some(Some(owner)) = OWNER.get() {
        after_stop(owner);
    }
}

fn after_stop(owner: &DisplayOwner) {
    if let Err(error) = owner.release() {
        warn!(%error, "The second-screen display did not go away when the stream stopped");
    }
}

/// The client of the transport's live session, if there is one. A device that
/// shows only its buttons sees no screen, so it counts as nobody here.
fn live_info(shared: &SharedControl) -> Option<crate::transport::session::ClientInfo> {
    let session = shared.session.lock();
    if session.is_active() {
        session.client_info().filter(|info| !info.only_deck())
    } else {
        None
    }
}

/// The sizes the second screen for `client` can have, in points, as on a
/// PC, but always for the Duo's inner screen.
pub(crate) fn modes_for(client: ClientScreen, saved: Option<DisplayProfile>) -> Vec<VddMode> {
    let profile = profile_for(client, saved);
    let side = |pixels: u32| u16::try_from(pixels).unwrap_or(u16::MAX);
    crate::vdd_settings::modes_for_client(
        side(profile.width_px),
        side(profile.height_px),
        client.refresh_hz,
    )
}

/// The user gave the live device's second screen this size in macOS'
/// display settings: it is that device's size from now on.
fn keep_size(shared: &SharedControl, device_id: u64, size: (u32, u32)) {
    let Some(info) = live_info(shared).filter(|info| info.device_id == device_id) else {
        return;
    };
    let mut memory = shared.vdd_resolutions.lock();
    if memory.keep(device_id, &modes_for(screen_of(&info), None), size) {
        memory.save();
    }
}

pub(super) fn screen_of(info: &crate::transport::session::ClientInfo) -> ClientScreen {
    ClientScreen {
        device_id: info.device_id,
        screen_px: info.screen_px,
        refresh_hz: info.refresh_hz,
    }
}

/// The live session as the display owner reads it on every turn: the
/// connected client and the saved profile for its device, from memory.
fn live_client(shared: &SharedControl, profiles: &ProfileView) -> Option<LiveClient> {
    let info = live_info(shared)?;
    let client = screen_of(&info);
    let saved = profiles.get(client.device_id);
    let modes = modes_for(client, saved);
    let size = shared
        .vdd_resolutions
        .lock()
        .size_for(client.device_id, &modes);
    Some(LiveClient {
        client,
        device_name: info.device_name,
        saved,
        side: shared.desk.placement(client.device_id),
        size,
    })
}

/// The device whose second screen is up, by the id it sent.
pub(crate) fn device_on_second_screen(shared: &SharedControl) -> Option<u64> {
    matches!(
        *shared.mac_second_screen.lock(),
        SecondScreenStatus::Active(_)
    )
    .then(|| live_info(shared))
    .flatten()
    .map(|info| info.device_id)
}

/// The user put the device on `side` of the Mac's screens, while its second
/// screen is up. Returns at once; the display owner moves the screen.
pub(crate) fn put_device(shared: &SharedControl, side: crate::arrangement::Placement) {
    if let Some(ipad) = device_on_second_screen(shared) {
        shared.desk.ask_for(Some(ipad), side);
        if let Some(Some(owner)) = OWNER.get() {
            owner.arrange(shared.desk.clone());
        }
    }
}

/// How often the window asked for that.
#[cfg(feature = "test-hooks")]
pub static TRIED_AGAIN: AtomicU64 = AtomicU64::new(0);

/// The user wants a second screen that couldn't be made tried again.
pub(crate) fn try_second_screen_again(shared: &SharedControl) {
    #[cfg(feature = "test-hooks")]
    TRIED_AGAIN.fetch_add(1, Ordering::SeqCst);
    if let Some(Some(owner)) = OWNER.get() {
        let mut status = shared.mac_second_screen.lock();
        if let SecondScreenStatus::Unavailable(why) = &*status {
            *status = SecondScreenStatus::Retrying(why.clone());
        }
        owner.try_again();
    }
}

/// A new second screen is still being put on its side.
pub(crate) fn placing_second_screen() -> bool {
    matches!(OWNER.get(), Some(Some(owner)) if owner.placing())
}

/// The host is quitting: remove the display rather than leave it to the
/// process exit.
pub fn release_at_quit() {
    if let Some(Some(owner)) = OWNER.get() {
        owner.release_at_quit();
    }
}

/// Where the second-screen settings come from: `settings.json`, re-read
/// only when it changes.
pub(crate) trait SettingsSource {
    /// The settings, if they changed since the last call (always on the
    /// first).
    fn changed(&mut self) -> Option<SettingsFile>;
}

/// `settings.json`, re-read when its modification time moves. Capture only
/// reads it; the display profiles are in their own file. A read or parse
/// failure keeps the last valid settings and leaves that modification time
/// unseen, so the next pass tries again.
struct SettingsOnDisk {
    path: Option<PathBuf>,
    seen: Option<Option<SystemTime>>,
    warned: Option<Option<SystemTime>>,
    /// Handed out if the very first read fails.
    fallback: Option<SettingsFile>,
}

impl SettingsOnDisk {
    fn at(path: Option<PathBuf>) -> Self {
        Self {
            path,
            seen: None,
            warned: None,
            fallback: None,
        }
    }

    /// The live host's reader, starting from the last good settings.
    fn live() -> Self {
        let path = crate::settings::settings_path();
        Self {
            fallback: path.as_deref().and_then(SettingsFile::last_good),
            ..Self::at(path)
        }
    }
}

impl SettingsSource for SettingsOnDisk {
    fn changed(&mut self) -> Option<SettingsFile> {
        let path = self.path.as_deref()?;
        let modified = std::fs::metadata(path)
            .ok()
            .and_then(|meta| meta.modified().ok());
        if self.seen == Some(modified) {
            return None;
        }
        match SettingsFile::read(path) {
            Ok(settings) => {
                self.seen = Some(modified);
                self.fallback = None;
                Some(settings)
            }
            Err(error) => {
                if self.warned != Some(modified) {
                    self.warned = Some(modified);
                    warn!(path = %path.display(), %error, "settings.json cannot be read; keeping the last good settings");
                }
                self.fallback.take()
            }
        }
    }
}

/// Whether a client is there to capture for.
struct Watched {
    shared: SharedControl,
    last: Option<Instant>,
}

impl Watched {
    fn new(shared: SharedControl) -> Self {
        Self { shared, last: None }
    }

    fn at(&mut self, now: Instant) -> bool {
        if self.shared.client_connected() {
            self.last = Some(now);
        }
        self.last
            .is_some_and(|last| now.saturating_duration_since(last) < LEFT_FOR)
    }
}

/// Picks the display to capture, every time the capture loop asks.
pub(crate) struct Targets<'a> {
    shared: SharedControl,
    owner: &'a DisplayOwner,
    settings_source: Box<dyn SettingsSource + 'a>,
    settings: SettingsFile,
    listing: Worker<bool>,
    /// Stamps the stage's heartbeats while the capture thread waits.
    heartbeat: Box<dyn FnMut() + 'a>,
    /// The main display now: the user can make another one it.
    main: Box<dyn Fn() -> u32 + 'a>,
    watched: Watched,
    /// The owner's answer that is still on its way, and to what.
    asked: Option<(Want, Asked)>,
    /// How long a pass waits for an answer while something is captured.
    patience: Duration,
    /// What the last pass chose.
    chosen: Option<u32>,
    /// The second screen and the size of its device's picture.
    second: Option<(u32, (u32, u32))>,
    /// The display ScreenCaptureKit was last seen to offer.
    listed: Option<u32>,
    /// A display it did not offer, and when to check it again.
    unlisted: Option<(u32, Instant)>,
}

impl<'a> Targets<'a> {
    pub(crate) fn new(
        shared: SharedControl,
        owner: &'a DisplayOwner,
        settings_source: Box<dyn SettingsSource + 'a>,
        lister: Box<dyn ContentLister>,
        heartbeat: Box<dyn FnMut() + 'a>,
        main: impl Fn() -> u32 + 'a,
    ) -> Self {
        Self {
            watched: Watched::new(shared.clone()),
            asked: None,
            patience: HEARTBEAT_SLICE,
            chosen: None,
            second: None,
            shared,
            owner,
            settings_source,
            settings: SettingsFile::default(),
            listing: Worker::spawn("display-listing", move |display_id| {
                lister.is_listed(display_id).unwrap_or(false)
            }),
            heartbeat,
            main: Box::new(main),
            listed: None,
            unlisted: None,
        }
    }

    fn set_status(&self, status: SecondScreenStatus) {
        let mut current = self.shared.mac_second_screen.lock();
        if *current == status {
            return;
        }
        match &status {
            SecondScreenStatus::Off => info!("Second screen off"),
            SecondScreenStatus::Waiting => info!("No client connected; capturing nothing"),
            SecondScreenStatus::Active(id) => info!(id, "Capturing the second-screen display"),
            SecondScreenStatus::NotCapturable(id) => warn!(
                id,
                "macOS has not made the second-screen display available to capture; \
                 mirroring the main display and checking again every few seconds"
            ),
            SecondScreenStatus::Retrying(why) => {
                info!(%why, "Mirroring the main display until the second screen is tried again")
            }
            SecondScreenStatus::Unavailable(why) => {
                warn!(%why, "Second screen unavailable; mirroring the main display")
            }
        }
        *current = status;
    }

    /// Whether ScreenCaptureKit offers `id`. A display seen before is
    /// capturable at once. A new one gets up to `LIST_WAIT` of wall-clock
    /// time, heartbeats included, however slow each call is; a call still
    /// running then is left to finish while the main display is mirrored.
    /// A display that was not listed is asked about again every
    /// `LIST_RECHECK` without blocking.
    fn capturable(&mut self, id: u32, now: Instant) -> bool {
        if self.listed == Some(id) {
            return true;
        }
        let listed = match self.unlisted {
            Some((pending, next)) if pending == id => {
                let listed = matches!(self.listing.answer(Duration::ZERO), Some((answered, true)) if answered == id);
                if !listed && now >= next && !self.listing.busy() {
                    self.listing.ask(id);
                    self.unlisted = Some((id, now + LIST_RECHECK));
                }
                listed
            }
            _ => {
                let listed = self.wait_listed(id);
                if !listed {
                    self.unlisted = Some((id, now + LIST_RECHECK));
                }
                listed
            }
        };
        if listed {
            self.listed = Some(id);
            self.unlisted = None;
        }
        listed
    }

    fn wait_listed(&mut self, id: u32) -> bool {
        let deadline = Instant::now() + LIST_WAIT;
        let mut ask_at = Instant::now();
        loop {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            if now >= ask_at {
                self.listing.ask(id);
            }
            let slice = HEARTBEAT_SLICE.min(deadline - now);
            match self.listing.answer(slice) {
                Some((answered, true)) if answered == id => return true,
                // An answer about this display, or a stale one about
                // another: ask again after a pause.
                Some(_) => ask_at = Instant::now() + LIST_POLL,
                None if !self.listing.busy() => std::thread::sleep(slice),
                None => {}
            }
            (self.heartbeat)();
        }
    }

    /// The owner's answer to `want`. Making a display takes seconds, and the
    /// owner can be at it for another try: while something is captured,
    /// that goes on, and `None` says the answer is still on its way.
    fn ask_owner(&mut self, want: Want) -> Option<Result<Option<VirtualDisplay>, DisplayError>> {
        let capturing = self.chosen.is_some();
        let (asked, patience) = match self.asked.take() {
            Some((before, asked)) if before == want && capturing => (asked, Duration::ZERO),
            _ => (self.owner.ask_for(want.clone()), self.patience),
        };
        let patience = if capturing { patience } else { REPLY_TIMEOUT };
        let deadline = Instant::now() + patience;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if let Some(answer) = asked.answer(left.min(HEARTBEAT_SLICE)) {
                return Some(answer);
            }
            if left.is_zero() {
                break;
            }
            (self.heartbeat)();
        }
        if !capturing {
            return Some(Err(not_answering()));
        }
        self.asked = Some((want, asked));
        None
    }

    fn choose(&mut self, now: Instant) -> Option<u32> {
        if let Some(settings) = self.settings_source.changed() {
            self.settings = settings;
        }
        let watched = self.watched.at(now);
        if !self.settings.mac_second_screen {
            // Off: no display of its own, only the main one.
            if let Some(Err(error)) = self.ask_owner(Want::off()) {
                warn!(%error, "The second-screen display did not go away");
            }
            self.set_status(SecondScreenStatus::Off);
            return watched.then(|| (self.main)());
        }
        if !watched {
            self.set_status(SecondScreenStatus::Waiting);
            return None;
        }
        // The owner reads the live session itself; the device this pass
        // saw is only a hint, which a later session can make stale.
        let want = Want {
            enabled: true,
            grace: Duration::from_secs(self.settings.mac_second_screen_grace_secs.into()),
            device: live_info(&self.shared).map(|info| info.device_id),
        };
        let Some(answer) = self.ask_owner(want) else {
            return self.chosen;
        };
        match answer {
            // Capture never writes profiles: the owner saves a new
            // device's default, and only explicit edits change one.
            Ok(Some(second)) => {
                self.second = Some((
                    second.id,
                    (second.profile.width_px, second.profile.height_px),
                ));
                self.shared.vdd_live.lock().size = Some(size_of(second.bounds));
                if self.capturable(second.id, now) {
                    self.set_status(SecondScreenStatus::Active(second.id));
                    return Some(second.id);
                }
                self.set_status(SecondScreenStatus::NotCapturable(second.id));
            }
            // The client left, or another took over since this pass looked:
            // the next one has its display.
            Ok(None) => self.set_status(SecondScreenStatus::Waiting),
            Err(DisplayError::Retrying(error)) => {
                self.set_status(SecondScreenStatus::Retrying(error.to_string()));
            }
            Err(error) => self.set_status(SecondScreenStatus::Unavailable(error.to_string())),
        }
        Some((self.main)())
    }
}

impl DisplayChoice for Targets<'_> {
    fn display(&mut self, now: Instant) -> Option<u32> {
        self.chosen = self.choose(now);
        self.chosen
    }

    fn picture(&self, display_id: u32) -> Option<(u32, u32)> {
        let (_, size) = self.second.filter(|(id, _)| *id == display_id)?;
        Some(size)
    }

    /// The stream could not find a display it was given. For the virtual
    /// display that means mirroring until a later check finds it; it is
    /// never a pipeline failure. For the main display it is.
    fn not_listed(&mut self, display_id: u32, now: Instant) -> bool {
        if display_id == (self.main)() {
            return false;
        }
        if self.listed == Some(display_id) {
            self.listed = None;
        }
        self.unlisted = Some((display_id, now + LIST_RECHECK));
        self.set_status(SecondScreenStatus::NotCapturable(display_id));
        true
    }
}

/// How long the sentence stays after macOS refused a capture its own check
/// allowed: that check can answer for the time the app started.
const REFUSED_RETRY: Duration = Duration::from_secs(5);

/// Captures this Mac, or says what to do on it for as long as macOS doesn't
/// let it be captured. Never makes macOS ask: ScreenCaptureKit is only
/// called once the permission is there.
pub(super) fn run_capture_loop(
    slot: &FrameSlot,
    shared: SharedControl,
    generation: u64,
    frame_number: &mut u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let publisher = Publisher::new(&shared, generation);
    publisher.publish(|_| shared.sharing_stopped.store(false, Ordering::SeqCst));
    let result = until_allowed(
        slot,
        publisher,
        frame_number,
        REFUSED_RETRY,
        || CGPreflightScreenCaptureAccess(),
        |frame_number| capture_this_mac(slot, shared.clone(), generation, frame_number),
    );
    if result
        .as_ref()
        .is_err_and(|error| error.is::<StoppedByUser>())
    {
        publisher.publish(|_| shared.sharing_stopped.store(true, Ordering::SeqCst));
    }
    result
}

fn until_allowed(
    slot: &FrameSlot,
    publisher: Publisher,
    frame_number: &mut u64,
    refused_retry: Duration,
    allowed: impl Fn() -> bool,
    mut capture: impl FnMut(&mut u64) -> Result<(), Box<dyn std::error::Error + Send + Sync>>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let shared = publisher.shared;
    // One that ended late leaves the next one's display alone.
    let no_input = || publisher.publish(|_| shared.input_display.set(InputDisplay::NONE));
    let mut refused: Option<Instant> = None;
    loop {
        if refused.is_some() || !allowed() {
            note_capture_blocked(publisher, CaptureBlock::ScreenRecordingDenied);
            no_input();
            let size = || {
                let info = live_info(shared)?;
                let profile = profile_for(screen_of(&info), None);
                (profile.width_px >= 320 && profile.height_px >= 240)
                    .then_some((profile.width_px, profile.height_px))
            };
            let done = || refused.is_none_or(|at| at.elapsed() >= refused_retry) && allowed();
            if super::mac_message::run(slot, publisher, frame_number, size, done) {
                return Ok(());
            }
        }
        let result = capture(frame_number);
        no_input();
        let denied = result.as_ref().err().is_some_and(|error| {
            error
                .downcast_ref::<CaptureUnavailable>()
                .is_some_and(|refusal| refusal.block == CaptureBlock::ScreenRecordingDenied)
        });
        if !denied {
            return result;
        }
        refused = Some(Instant::now());
    }
}

/// Why this Mac's screen can't be captured just now, when macOS says so: the
/// screen is locked or shows another user, or no display is on.
pub(super) fn away() -> Option<CaptureBlock> {
    #[cfg(test)]
    if let Some(told) = tests::AWAY.get() {
        return told;
    }
    if crate::input::mac::cg::screen_locked() {
        return Some(CaptureBlock::SecureDesktop);
    }
    let main = CGMainDisplayID();
    (main == 0 || CGDisplayIsAsleep(main)).then_some(CaptureBlock::NoDisplay)
}

/// With nobody connected, no new picture shows that a pause is over: what
/// macOS says does.
pub(super) fn nobody_to_capture_for(publisher: Publisher) {
    let paused = publisher.shared.capture_block.lock().is_some();
    if paused && away().is_none() {
        note_capture_resumed(publisher);
    }
}

fn capture_this_mac(
    slot: &FrameSlot,
    shared: SharedControl,
    generation: u64,
    frame_number: &mut u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let Some(owner) = owner(&shared) else {
        return super::sck::stream::run_capture_loop(
            slot,
            shared.clone(),
            generation,
            frame_number,
            &mut MainOnly(Watched::new(shared)),
        );
    };
    let heartbeat_shared = shared.clone();
    let mut targets = Targets::new(
        shared.clone(),
        owner,
        Box::new(SettingsOnDisk::live()),
        Box::new(ScreenCaptureKitLister),
        // A bounded wait inside one capture pass: keep the stage alive.
        Box::new(move || {
            super::idle_heartbeat(&heartbeat_shared, crate::clock::host_now_us() / 1000)
        }),
        || CGMainDisplayID(),
    );
    super::sck::stream::run_capture_loop(slot, shared, generation, frame_number, &mut targets)
}

/// The main display, when there is no display owner at all.
struct MainOnly(Watched);

impl DisplayChoice for MainOnly {
    fn display(&mut self, now: Instant) -> Option<u32> {
        self.0.at(now).then(|| CGMainDisplayID())
    }

    fn not_listed(&mut self, _display_id: u32, _now: Instant) -> bool {
        false
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::virtual_display::fake::{FakeDisplays, Op};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use std::sync::{mpsc, Arc};

    pub(crate) const MAIN: u32 = 1;

    thread_local! {
        /// What macOS says of the screen in this test ([`away`]).
        pub(super) static AWAY: std::cell::Cell<Option<Option<CaptureBlock>>> =
            const { std::cell::Cell::new(None) };
    }

    impl Targets<'_> {
        /// Waits for every answer, however busy the machine is.
        fn patient(mut self) -> Self {
            self.patience = Duration::from_secs(10);
            self
        }

        /// The display a pass with a client chose.
        pub(crate) fn shown(&mut self, now: Instant) -> u32 {
            self.display(now).expect("a client is connected")
        }
    }

    /// Settings held in memory.
    pub(crate) struct MemorySettings {
        pub(crate) next: Option<SettingsFile>,
    }

    impl SettingsSource for MemorySettings {
        fn changed(&mut self) -> Option<SettingsFile> {
            self.next.take()
        }
    }

    pub(crate) fn temp_dir(name: &str) -> PathBuf {
        // Path-safe on every platform: no Debug output in the name.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "eternal-mac-screen-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(crate) fn enabled() -> SettingsFile {
        SettingsFile {
            mac_second_screen: true,
            ..Default::default()
        }
    }

    fn disabled() -> SettingsFile {
        SettingsFile {
            mac_second_screen: false,
            ..Default::default()
        }
    }

    pub(crate) fn connect(shared: &SharedControl, device_id: u64, screen: (u16, u16)) {
        connect_as(shared, device_id, screen, 0);
        assert!(shared.client_connected());
    }

    fn connect_as(shared: &SharedControl, device_id: u64, screen: (u16, u16), feature_caps: u16) {
        use crate::transport::link::PeerId;
        use crate::transport::session::ConfigSource;
        use eternal_wire::v2::control::{ControlMessage, Hello2, StreamConfig, CAP_DECODE_HEVC};
        struct Config;
        impl ConfigSource for Config {
            fn stream_config(&self) -> StreamConfig {
                StreamConfig {
                    stream_epoch: 1,
                    width: 640,
                    height: 360,
                    fps: 60,
                    codec: 0,
                    flags: 0,
                    bitrate_bps: 15_000_000,
                }
            }
            fn host_name(&self) -> String {
                "TEST".into()
            }
        }
        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 1 + u32::from(feature_caps),
            listen_port: 50000,
            decoder_caps: CAP_DECODE_HEVC,
            feature_caps,
            screen_px_w: screen.0,
            screen_px_h: screen.1,
            screen_pt_w: screen.0 / 2,
            screen_pt_h: screen.1 / 2,
            refresh_hz: 120,
            device_name: "Duo".into(),
            device_id,
            preferred_fps: 0,
            auth_token: [0; 16],
            pairing_code: 0,
        });
        let peer = PeerId::udp(std::net::SocketAddr::from(([10, 0, 0, 2], 50000)));
        shared
            .session
            .lock()
            .handle_control(peer, 0, hello, &Config, Instant::now());
        let session = shared.session.lock();
        assert_eq!(session.client_info().unwrap().device_id, device_id);
    }

    /// A display owner over fake displays that reports what it does. It
    /// follows `shared`'s session as the host does, with no profile store.
    pub(crate) fn fake_owner(shared: &SharedControl) -> (DisplayOwner, mpsc::Receiver<Op>) {
        let (owner, ops, _) = fake_owner_with(|| {}, shared, None);
        (owner, ops)
    }

    /// The same, with its profile store at `profiles`, as the host's is
    /// beside `settings.json`, running `during_create` while a display is
    /// being made. Wired as the host's is (`spawn_owner`); the view is the
    /// owner's.
    pub(crate) fn fake_owner_with(
        during_create: impl Fn() + Send + 'static,
        shared: &SharedControl,
        profiles: Option<PathBuf>,
    ) -> (DisplayOwner, mpsc::Receiver<Op>, ProfileView) {
        use crate::virtual_display::{DisplayError, DisplaySpec, VirtualDisplay};
        let (ops_tx, ops) = mpsc::channel();
        struct Reporting(FakeDisplays, mpsc::Sender<Op>, Box<dyn Fn() + Send>);
        impl crate::virtual_display::VirtualDisplayManager for Reporting {
            fn create(&mut self, spec: &DisplaySpec) -> Result<VirtualDisplay, DisplayError> {
                (self.2)();
                let _ = self.1.send(Op::Create(spec.clone()));
                self.0.create(spec)
            }
            fn change_mode(
                &mut self,
                display: &VirtualDisplay,
                spec: &DisplaySpec,
            ) -> Result<VirtualDisplay, DisplayError> {
                let _ = self.1.send(Op::ChangeMode(display.id, spec.profile));
                self.0.change_mode(display, spec)
            }
            fn set_size(
                &mut self,
                display: &VirtualDisplay,
                size: (u32, u32),
            ) -> Result<(), DisplayError> {
                self.0.set_size(display, size)
            }
            fn remove(&mut self, display: &VirtualDisplay) -> Result<(), DisplayError> {
                let _ = self.1.send(Op::Remove(display.id));
                self.0.remove(display)
            }
            fn bounds(
                &self,
                display: &VirtualDisplay,
            ) -> Option<crate::input::mac::display::DisplayBounds> {
                self.0.bounds(display)
            }
            fn move_to(
                &mut self,
                side: crate::arrangement::Placement,
            ) -> Result<Vec<crate::arrangement::Screen>, crate::arrangement::NotMoved> {
                self.0.move_to(side)
            }
            fn screens(&mut self) -> Vec<crate::arrangement::Screen> {
                self.0.screens()
            }
        }
        let during_create: Box<dyn Fn() + Send> = Box::new(during_create);
        let (owner, view) = spawn_owner(
            move || Ok(Reporting(FakeDisplays::default(), ops_tx, during_create)),
            shared,
            ProfileStore::at(profiles),
        )
        .expect("owner thread");
        (owner, ops, view)
    }

    /// ScreenCaptureKit, faked: lists a display after so many checks.
    pub(crate) struct FakeLister {
        pub(crate) listed_after: Option<u32>,
        pub(crate) checks: Arc<AtomicU32>,
    }

    impl FakeLister {
        pub(crate) fn listed() -> Self {
            Self::after(Some(0))
        }

        pub(crate) fn after(listed_after: Option<u32>) -> Self {
            Self {
                listed_after,
                checks: Default::default(),
            }
        }
    }

    impl ContentLister for FakeLister {
        fn is_listed(&self, display_id: u32) -> Result<bool, CaptureFailure> {
            assert_ne!(display_id, MAIN, "only virtual displays are checked");
            let checks = self.checks.fetch_add(1, Ordering::SeqCst);
            Ok(self.listed_after.is_some_and(|after| checks >= after))
        }
    }

    pub(crate) fn targets<'a>(
        shared: &SharedControl,
        owner: &'a DisplayOwner,
        settings: Box<dyn SettingsSource + 'a>,
        lister: FakeLister,
    ) -> Targets<'a> {
        Targets::new(
            shared.clone(),
            owner,
            settings,
            Box::new(lister),
            Box::new(|| {}),
            || MAIN,
        )
        .patient()
    }

    /// What the capture loop does with the answers: it starts a stream
    /// whenever the chosen display changes, within one generation.
    pub(crate) fn streams_started(answers: &[u32]) -> Vec<u32> {
        let mut started: Vec<u32> = Vec::new();
        for &answer in answers {
            if started.last() != Some(&answer) {
                started.push(answer);
            }
        }
        started
    }

    #[test]
    fn a_client_connecting_re_targets_capture_to_its_virtual_display() {
        let shared = SharedControl::new(0, 15_000_000);
        let generation =
            crate::supervisor::CURRENT_GENERATION.load(std::sync::atomic::Ordering::SeqCst);
        let dir = temp_dir("connect");
        let profiles = dir.join("display-profiles.json");
        let (owner, ops, _) = fake_owner_with(|| {}, &shared, Some(profiles.clone()));
        let mut targets = targets(
            &shared,
            &owner,
            Box::new(MemorySettings {
                next: Some(enabled()),
            }),
            FakeLister::listed(),
        );
        let now = Instant::now();
        let mut answers = Vec::new();
        // Startup: no client, so nothing is captured.
        for _ in 0..3 {
            assert_eq!(targets.display(now), None);
        }
        assert_eq!(
            *shared.mac_second_screen.lock(),
            SecondScreenStatus::Waiting
        );
        assert!(ops.try_recv().is_err(), "no display made without a client");
        // The Duo connects, folded. The next pass captures its display,
        // and its default profile is saved, once: later passes find it.
        connect(&shared, 0xd0, (1398, 2034));
        answers.push(targets.shown(now));
        let written = saved_soon(&profiles);
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(10));
            answers.push(targets.shown(now));
        }
        assert_eq!(on_disk(&profiles), written);
        let Ok(Op::Create(spec)) = ops.try_recv() else {
            panic!("expected the display to be made")
        };
        assert_eq!(
            (spec.profile.width_px, spec.profile.height_px),
            (2670, 1878)
        );
        let virtual_id = *answers.last().unwrap();
        assert_ne!(virtual_id, MAIN);
        assert_eq!(streams_started(&answers), [virtual_id]);
        // Made once, its profile saved once, and the generation never
        // changed: no pipeline restart was involved.
        assert!(ops.try_recv().is_err());
        assert_eq!(
            ProfileStore::at(Some(profiles)).get(0xd0),
            Some(spec.profile)
        );
        assert!(crate::supervisor::generation_is_current(generation));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The size chosen in the window reaches the display by itself, and the
    /// picture stays the device's own.
    #[test]
    fn the_chosen_text_size_is_the_displays_and_the_picture_stays_the_devices() {
        let mut shared = SharedControl::new(0, 15_000_000);
        shared.this_mac = true;
        {
            let mut sizes = shared.vdd_resolutions.lock();
            sizes.normal_text = true;
            sizes.duo_bigger_text = true;
        }
        let (owner, ops) = fake_owner(&shared);
        let mut targets = targets(
            &shared,
            &owner,
            Box::new(MemorySettings {
                next: Some(enabled()),
            }),
            FakeLister::listed(),
        );
        // Folded: the sizes are still the inner screen's.
        connect(&shared, 0xd0, (1398, 2034));
        let id = targets.shown(Instant::now());
        assert_eq!(targets.picture(id), Some((2670, 1878)));
        assert_eq!(targets.picture(MAIN), None, "the Mac's own size");
        let menu = || crate::capture::vdd_resolution_menu(&shared).unwrap();
        let sizes = menu().text_sizes().unwrap();
        assert_eq!(sizes, [(2670, 1878), (2002, 1408), (1334, 938)]);
        assert_eq!(menu().current, sizes[2], "a new Duo starts at Bigger");

        for size in [sizes[1], sizes[0], sizes[2]] {
            crate::capture::choose_vdd_resolution(&shared, size);
            assert_eq!(menu().saved, size);
            let deadline = Instant::now() + Duration::from_secs(30);
            while menu().current != size {
                assert!(Instant::now() < deadline, "still at {:?}", menu().current);
                std::thread::sleep(Duration::from_millis(5));
                assert_eq!(targets.shown(Instant::now()), id);
            }
            assert_eq!(targets.picture(id), Some((2670, 1878)));
        }
        let ops: Vec<_> = ops.try_iter().collect();
        assert!(matches!(ops[..], [Op::Create(_)]), "one display: {ops:?}");
    }

    #[test]
    fn a_size_from_system_settings_is_kept_for_the_connected_device() {
        let mut shared = SharedControl::new(0, 15_000_000);
        shared.this_mac = true;
        shared.vdd_resolutions.lock().normal_text = true;
        let chosen = |id| shared.vdd_resolutions.lock().choices.chosen(id);
        keep_size(&shared, 0xd0, (1600, 1126));
        assert_eq!(chosen(0xd0), None, "nobody is connected");
        connect(&shared, 0xd0, (2670, 1878));
        keep_size(&shared, 0xd1, (1600, 1126));
        assert_eq!((chosen(0xd0), chosen(0xd1)), (None, None));
        keep_size(&shared, 0xd0, (1600, 1126));
        assert_eq!(chosen(0xd0), Some((1600, 1126)));
        let live = live_client(&shared, &ProfileView::default()).unwrap();
        assert_eq!(live.size, Some((1600, 1126)), "also the next time");
    }

    #[test]
    fn a_changed_saved_profile_re_targets_to_the_new_display() {
        let shared = SharedControl::new(0, 15_000_000);
        let dir = temp_dir("profile-change");
        let profiles = dir.join("display-profiles.json");
        let (owner, ops, view) = fake_owner_with(|| {}, &shared, Some(profiles.clone()));
        let mut targets = targets(
            &shared,
            &owner,
            Box::new(MemorySettings {
                next: Some(enabled()),
            }),
            FakeLister::listed(),
        );
        connect(&shared, 0xd0, (2670, 1878));
        let now = Instant::now();
        let first = targets.shown(now);
        // The outer size is saved for this device (the file's time moves).
        std::thread::sleep(Duration::from_millis(20));
        let outer = crate::display_profile::DisplayProfile {
            width_px: 2034,
            height_px: 1398,
            refresh_hz: 120,
            hidpi: true,
        };
        assert!(ProfileStore::at(Some(profiles.clone())).remember(0xd0, outer));
        // The owner's view has it within a reload; the next pass applies it.
        until_viewed(&view, 0xd0, outer);
        let second = targets.shown(now);
        assert_eq!(targets.shown(now), second);
        // The edit stands: nothing wrote the old size back.
        assert_eq!(ProfileStore::at(Some(profiles)).get(0xd0), Some(outer));
        std::fs::remove_dir_all(dir).unwrap();
        assert_ne!(second, first);
        assert_ne!(second, MAIN);
        let ops: Vec<_> = ops.try_iter().collect();
        assert!(
            matches!(ops[..], [Op::Create(_), Op::Remove(id), Op::Create(_)] if id == first),
            "{ops:?}"
        );
    }

    #[test]
    fn a_long_gap_between_generations_keeps_the_display_until_the_session_ends() {
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops) = fake_owner(&shared);
        let settings = || {
            Box::new(MemorySettings {
                next: Some(SettingsFile {
                    mac_second_screen_grace_secs: 5,
                    ..enabled()
                }),
            })
        };
        connect(&shared, 0xd0, (2670, 1878));
        let mut first = targets(&shared, &owner, settings(), FakeLister::listed());
        let id = first.shown(Instant::now());
        // The generation ends; none follows for longer than the grace
        // period, while the session stays active.
        drop(first);
        std::thread::sleep(crate::virtual_display::MIN_GRACE + Duration::from_secs(1));
        let mut second = targets(&shared, &owner, settings(), FakeLister::listed());
        assert_eq!(second.shown(Instant::now()), id);
        let made: Vec<_> = ops.try_iter().collect();
        assert!(matches!(made[..], [Op::Create(_)]), "{made:?}");
        drop(second);
        // The transport loses the session: removed after the grace period.
        let gone = Instant::now();
        let _ = shared
            .session
            .lock()
            .link_lost(crate::transport::link::LinkId::Udp);
        assert!(!shared.client_connected());
        assert_eq!(
            ops.recv_timeout(Duration::from_secs(10)),
            Ok(Op::Remove(id))
        );
        assert!(gone.elapsed() >= crate::virtual_display::MIN_GRACE);
    }

    /// A device that shows only its buttons sees no screen: its display goes a
    /// grace period after the switch, and it gets none. A shorter look at the
    /// buttons, or buttons over the picture, leave it as it is.
    #[test]
    fn a_device_with_nothing_but_buttons_does_not_keep_the_second_screen() {
        use eternal_wire::v2::control::{FEATURE_DECK, FEATURE_ONLY_DECK};
        const BUTTONS: u16 = FEATURE_DECK | FEATURE_ONLY_DECK;
        let duo = (2670, 1878);
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops) = fake_owner(&shared);
        let settings = SettingsFile {
            mac_second_screen_grace_secs: 5,
            ..enabled()
        };
        let mut targets = targets(
            &shared,
            &owner,
            Box::new(MemorySettings {
                next: Some(settings),
            }),
            FakeLister::listed(),
        );
        let made = |ops: &mpsc::Receiver<Op>| ops.try_iter().collect::<Vec<_>>();
        connect(&shared, 0xd0, duo);
        let id = targets.shown(Instant::now());
        assert!(matches!(made(&ops)[..], [Op::Create(_)]));

        // Over the picture.
        connect_as(&shared, 0xd0, duo, FEATURE_DECK);
        assert_eq!(targets.shown(Instant::now()), id);

        // Nothing but them for a moment, and back.
        connect_as(&shared, 0xd0, duo, BUTTONS);
        assert_eq!(targets.display(Instant::now()), Some(id));
        std::thread::sleep(Duration::from_millis(300));
        connect(&shared, 0xd0, duo);
        assert_eq!(targets.shown(Instant::now()), id);

        // Then a phone comes for its buttons, and stays.
        let left = Instant::now();
        let _ = shared
            .session
            .lock()
            .link_lost(crate::transport::link::LinkId::Udp);
        connect_as(&shared, 0xd1, (1206, 2622), BUTTONS);
        assert_eq!(targets.display(left), Some(id), "the other may be back");
        assert_eq!(made(&ops), [], "it needs none of its own");
        assert_eq!(targets.display(left + LEFT_FOR), None);
        assert_eq!(
            ops.recv_timeout(Duration::from_secs(10)),
            Ok(Op::Remove(id))
        );
        assert!(left.elapsed() >= crate::virtual_display::MIN_GRACE);
        assert_eq!(targets.display(Instant::now() + LEFT_FOR), None);
        assert_eq!(made(&ops), []);
    }

    /// What is on disk, and when it was last written.
    fn on_disk(path: &std::path::Path) -> (String, SystemTime) {
        (
            std::fs::read_to_string(path).unwrap(),
            std::fs::metadata(path).unwrap().modified().unwrap(),
        )
    }

    /// Waits for the owner's view of the profiles to show `profile` for
    /// `device_id`: an edit reaches it within a reload.
    fn until_viewed(
        view: &ProfileView,
        device_id: u64,
        profile: crate::display_profile::DisplayProfile,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while view.get(device_id) != Some(profile) {
            assert!(
                Instant::now() < deadline,
                "the edit never reached the owner"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// `on_disk` once the owner's first-time save, which follows its
    /// answer, has written the file.
    fn saved_soon(path: &std::path::Path) -> (String, SystemTime) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !path.exists() {
            assert!(
                Instant::now() < deadline,
                "the first profile was never saved"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        on_disk(path)
    }

    #[test]
    fn stale_and_idle_passes_never_write_over_an_edited_profile() {
        // The owner's live session is the Duo's (B); `seen`
        // is what a stale capture pass snapshotted: an iPad (A).
        let live = SharedControl::new(0, 15_000_000);
        let seen = SharedControl::new(0, 15_000_000);
        let dir = temp_dir("stale-device");
        let path = dir.join("display-profiles.json");
        let (owner, ops, view) = fake_owner_with(|| {}, &live, Some(path.clone()));
        let settings = || {
            Box::new(MemorySettings {
                next: Some(enabled()),
            })
        };
        connect(&live, 0xd0, (2670, 1878));
        connect(&seen, 0x1a, (1668, 2420));
        let mut current = targets(&live, &owner, settings(), FakeLister::listed());
        let mut stale = targets(&seen, &owner, settings(), FakeLister::listed());
        let first = current.shown(Instant::now());
        assert_ne!(first, MAIN);
        // 1. B's saved profile is edited to the outer size.
        std::thread::sleep(Duration::from_millis(20));
        let outer = crate::display_profile::DisplayProfile {
            width_px: 2034,
            height_px: 1398,
            refresh_hz: 120,
            hidpi: true,
        };
        assert!(ProfileStore::at(Some(path.clone())).remember(0xd0, outer));
        let edited = on_disk(&path);
        until_viewed(&view, 0xd0, outer);
        // 2. A stale A request arrives first: it gets B's display as it is,
        //    and the store is not touched.
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(stale.shown(Instant::now()), first);
        assert_eq!(on_disk(&path), edited);
        // 3. B's session ends; an idle pass during grace keeps capturing
        //    the kept display and does not touch the store either.
        let _ = live
            .session
            .lock()
            .link_lost(crate::transport::link::LinkId::Udp);
        assert!(!live.client_connected());
        for pass in [&mut current, &mut stale] {
            std::thread::sleep(Duration::from_millis(10));
            assert_eq!(pass.shown(Instant::now()), first);
        }
        assert_eq!(on_disk(&path), edited);
        assert!(matches!(
            ops.try_iter().collect::<Vec<_>>()[..],
            [Op::Create(_)]
        ));
        // 4. B reconnects: its next own pass recreates at the edited size.
        connect(&live, 0xd0, (2670, 1878));
        let second = current.shown(Instant::now());
        assert_ne!(second, first);
        let ops: Vec<_> = ops.try_iter().collect();
        assert!(
            matches!(&ops[..], [Op::Remove(id), Op::Create(spec)] if *id == first && spec.profile == outer),
            "{ops:?}"
        );
        let mut saved = ProfileStore::at(Some(path.clone()));
        assert_eq!(saved.get(0xd0), Some(outer));
        assert_eq!(saved.get(0x1a), None);
        assert_eq!(on_disk(&path), edited);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Writes settings the way the host does: a temporary file, renamed.
    pub(crate) fn write_settings(path: &std::path::Path, settings: &SettingsFile) {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(settings).unwrap()).unwrap();
        std::fs::rename(&tmp, path).unwrap();
    }

    #[test]
    fn turning_second_screen_off_during_creation_stays_off() {
        let dir = temp_dir("race");
        let settings_path = dir.join("settings.json");
        write_settings(&settings_path, &enabled());
        let user_path = settings_path.clone();
        // The user turns second screen off while the display is being made.
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops, _) = fake_owner_with(
            move || {
                std::thread::sleep(Duration::from_millis(20));
                write_settings(&user_path, &disabled());
            },
            &shared,
            Some(dir.join("display-profiles.json")),
        );
        let mut targets = Targets::new(
            shared.clone(),
            &owner,
            Box::new(SettingsOnDisk::at(Some(settings_path.clone()))),
            Box::new(FakeLister::listed()),
            Box::new(|| {}),
            || MAIN,
        )
        .patient();
        connect(&shared, 0xd0, (2670, 1878));
        let id = targets.shown(Instant::now());
        assert_ne!(id, MAIN, "the display made before the edit is captured");
        // The profile was saved, and the user's edit was not overwritten.
        saved_soon(&dir.join("display-profiles.json"));
        let on_disk = SettingsFile::load_from(&settings_path);
        assert!(!on_disk.mac_second_screen, "flipped back on");
        assert_eq!(
            ProfileStore::at(Some(dir.join("display-profiles.json")))
                .get(0xd0)
                .map(|p| (p.width_px, p.height_px)),
            Some((2670, 1878))
        );
        // The next pass sees the edit: the display goes, the main display
        // is mirrored.
        assert_eq!(targets.shown(Instant::now()), MAIN);
        let ops: Vec<_> = ops.try_iter().collect();
        assert!(
            matches!(ops[..], [Op::Create(_), Op::Remove(removed)] if removed == id),
            "{ops:?}"
        );
        assert!(!SettingsFile::load_from(&settings_path).mac_second_screen);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_settings_file_keeps_the_display_and_the_last_valid_settings() {
        let dir = temp_dir("damaged");
        let path = dir.join("settings.json");
        let valid = |grace: u32, on: bool| SettingsFile {
            mac_second_screen: on,
            mac_second_screen_grace_secs: grace,
            ..Default::default()
        };
        write_settings(&path, &valid(30, true));
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops) = fake_owner(&shared);
        let mut targets = Targets::new(
            shared.clone(),
            &owner,
            Box::new(SettingsOnDisk::at(Some(path.clone()))),
            Box::new(FakeLister::listed()),
            Box::new(|| {}),
            || MAIN,
        )
        .patient();
        connect(&shared, 0xd0, (2670, 1878));
        let id = targets.shown(Instant::now());
        assert_ne!(id, MAIN);
        // Another program writes in place and is caught half-way, then
        // leaves invalid JSON: each pass keeps the display and the values.
        for broken in ["{\"mac_second_screen\": tr", "", "not json"] {
            std::thread::sleep(Duration::from_millis(10));
            std::fs::write(&path, broken).unwrap();
            for _ in 0..3 {
                assert_eq!(targets.shown(Instant::now()), id, "{broken:?}");
            }
            assert!(targets.settings.mac_second_screen);
            assert_eq!(targets.settings.mac_second_screen_grace_secs, 30);
        }
        // The next valid write is picked up.
        std::thread::sleep(Duration::from_millis(10));
        write_settings(&path, &valid(90, true));
        assert_eq!(targets.shown(Instant::now()), id);
        assert_eq!(targets.settings.mac_second_screen_grace_secs, 90);
        assert!(ops.try_iter().all(|op| !matches!(op, Op::Remove(_))));
        std::thread::sleep(Duration::from_millis(10));
        write_settings(&path, &valid(90, false));
        assert_eq!(targets.shown(Instant::now()), MAIN);
        assert!(matches!(ops.try_recv(), Ok(Op::Remove(removed)) if removed == id));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_first_read_that_fails_starts_from_the_last_good_settings() {
        let dir = temp_dir("first-read");
        let path = dir.join("settings.json");
        std::fs::write(&path, "{").unwrap();
        let mut reader = SettingsOnDisk {
            fallback: Some(enabled()),
            ..SettingsOnDisk::at(Some(path.clone()))
        };
        assert!(reader.changed().unwrap().mac_second_screen);
        // Still broken: nothing new, and nothing marked as seen.
        assert!(reader.changed().is_none());
        std::thread::sleep(Duration::from_millis(10));
        write_settings(&path, &disabled());
        assert!(!reader.changed().unwrap().mac_second_screen);
        assert!(reader.changed().is_none(), "read once per change");
        // A missing file is the defaults, not an error.
        let mut missing = SettingsOnDisk::at(Some(dir.join("absent.json")));
        assert!(missing.changed().unwrap().mac_second_screen);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Without the permission the device gets the sentence and nothing is
    /// captured; once it is there, capture starts in the same stream. A
    /// refusal after macOS said yes goes back to the sentence for a while.
    #[test]
    fn nothing_is_captured_until_macos_allows_it() {
        let shared = SharedControl::new(0, 1_000_000);
        let publisher = Publisher::live(&shared);
        shared.input_display.set(7);
        let (slot, frames) = super::super::frame_slot();
        connect(&shared, 0xd0, (640, 480));

        let looks = AtomicU32::new(0);
        let mut captures = 0;
        let mut frame_number = 0;
        until_allowed(
            &slot,
            publisher,
            &mut frame_number,
            Duration::from_millis(100),
            // Granted at the fourth look.
            || looks.fetch_add(1, Ordering::SeqCst) >= 3,
            |frame_number| {
                captures += 1;
                assert_eq!(
                    *shared.capture_block.lock(),
                    Some(CaptureBlock::ScreenRecordingDenied),
                    "said until a real picture clears it"
                );
                assert_eq!(shared.input_display.get(), InputDisplay::NONE);
                assert!(*frame_number >= captures, "a picture before each");
                let message = frames.blocking_take().expect("the sentence");
                assert_eq!((message.width, message.height), (640, 480));
                shared.input_display.set(9);
                if captures == 1 {
                    return Err(CaptureFailure::PermissionDenied.into_error(None));
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(captures, 2);
        assert_eq!(shared.input_display.get(), InputDisplay::NONE);

        // Any other failure is the stage's to handle, as before.
        let failed = until_allowed(
            &slot,
            publisher,
            &mut frame_number,
            Duration::ZERO,
            || true,
            |_| Err("the display went away".into()),
        );
        assert_eq!(failed.unwrap_err().to_string(), "the display went away");

        // A capture that comes back after another stream took over leaves
        // that one's display, and its reason, alone.
        shared.input_display.set(7);
        let _ = until_allowed(
            &slot,
            publisher.replaced(),
            &mut frame_number,
            Duration::ZERO,
            || true,
            |_| Err("too late".into()),
        );
        assert_eq!(shared.input_display.get(), 7);
    }

    #[test]
    fn turning_second_screen_off_while_running_mirrors_and_removes_the_display() {
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops) = fake_owner(&shared);
        let mut targets = targets(
            &shared,
            &owner,
            Box::new(MemorySettings {
                next: Some(enabled()),
            }),
            FakeLister::listed(),
        );
        connect(&shared, 0xd0, (2670, 1878));
        let virtual_id = targets.shown(Instant::now());
        targets.settings_source = Box::new(MemorySettings {
            next: Some(disabled()),
        });
        assert_eq!(targets.shown(Instant::now()), MAIN);
        let ops: Vec<_> = ops.try_iter().collect();
        assert!(
            matches!(ops[..], [Op::Create(_), Op::Remove(id)] if id == virtual_id),
            "{ops:?}"
        );
    }

    /// A second screen that macOS never gives, taking its time each time:
    /// the main screen is shown meanwhile, capture goes on, and it isn't
    /// tried over and over.
    #[test]
    fn a_second_screen_that_never_comes_leaves_the_main_screen_running() {
        let shared = SharedControl::new(0, 15_000_000);
        connect(&shared, 0xd0, (2670, 1878));
        let creates = Arc::new(AtomicU32::new(0));
        let (made, live) = (creates.clone(), shared.clone());
        let owner = DisplayOwner::spawn(
            move || Ok(Never(made)),
            move || live_client(&live, &ProfileView::default()),
            |_, _| {},
            |_, _| {},
        )
        .unwrap();
        let mut machine = crate::supervisor::Machine::new(1);
        let mut watchdog = |when: &str| {
            let now = crate::clock::host_now_us() / 1000;
            let why = crate::supervisor::wedge_reason_at(&shared, &mut machine, now);
            assert_eq!(why, None, "{when}");
        };
        let beat_shared = shared.clone();
        let mut targets = Targets::new(
            shared.clone(),
            &owner,
            Box::new(MemorySettings {
                next: Some(enabled()),
            }),
            Box::new(FakeLister::listed()),
            Box::new(move || {
                crate::capture::idle_heartbeat(&beat_shared, crate::clock::host_now_us() / 1000)
            }),
            || MAIN,
        );
        // Nothing is captured yet: this pass waits, and says it is alive.
        assert_eq!(targets.shown(Instant::now()), MAIN);
        watchdog("the first try");
        assert!(matches!(
            *shared.mac_second_screen.lock(),
            SecondScreenStatus::Retrying(_)
        ));
        // The next try, two seconds later, takes as long, and no pass waits
        // for it: the main screen's picture goes on.
        let (start, mut slowest) = (Instant::now(), Duration::ZERO);
        while start.elapsed() < Never::TAKES + Duration::from_millis(3_500) {
            let pass = Instant::now();
            assert_eq!(targets.shown(pass), MAIN);
            slowest = slowest.max(pass.elapsed());
            crate::capture::idle_heartbeat(&shared, crate::clock::host_now_us() / 1000);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(slowest < Duration::from_secs(1), "a pass took {slowest:?}");
        assert_eq!(creates.load(Ordering::SeqCst), 2);
    }

    /// macOS makes a display that never comes online.
    struct Never(Arc<AtomicU32>);

    impl Never {
        /// Longer than the 3 s of silence that restart a capture.
        const TAKES: Duration = Duration::from_millis(3_200);
    }

    impl crate::virtual_display::VirtualDisplayManager for Never {
        fn create(
            &mut self,
            _: &crate::virtual_display::DisplaySpec,
        ) -> Result<VirtualDisplay, DisplayError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Self::TAKES);
            Err(DisplayError::NotOnline(9))
        }
        fn change_mode(
            &mut self,
            _: &VirtualDisplay,
            _: &crate::virtual_display::DisplaySpec,
        ) -> Result<VirtualDisplay, DisplayError> {
            unreachable!("nothing was made")
        }
        fn set_size(&mut self, _: &VirtualDisplay, _: (u32, u32)) -> Result<(), DisplayError> {
            unreachable!("nothing was made")
        }
        fn remove(&mut self, _: &VirtualDisplay) -> Result<(), DisplayError> {
            Ok(())
        }
        fn bounds(&self, _: &VirtualDisplay) -> Option<crate::input::mac::display::DisplayBounds> {
            None
        }
        fn move_to(
            &mut self,
            _: crate::arrangement::Placement,
        ) -> Result<Vec<crate::arrangement::Screen>, crate::arrangement::NotMoved> {
            Err(crate::arrangement::NotMoved::NotExtended)
        }
        fn screens(&mut self) -> Vec<crate::arrangement::Screen> {
            Vec::new()
        }
    }

    #[test]
    fn capture_ends_a_moment_after_the_last_client_left() {
        for settings in [enabled(), disabled()] {
            let second_screen = settings.mac_second_screen;
            let shared = SharedControl::new(0, 15_000_000);
            let (owner, _ops) = fake_owner(&shared);
            let mut targets = targets(
                &shared,
                &owner,
                Box::new(MemorySettings {
                    next: Some(settings),
                }),
                FakeLister::listed(),
            );
            let now = Instant::now();
            assert_eq!(targets.display(now), None, "nobody is there");
            connect(&shared, 0xd0, (2670, 1878));
            let id = targets.shown(now);
            assert_eq!(id != MAIN, second_screen);
            let _ = shared
                .session
                .lock()
                .link_lost(crate::transport::link::LinkId::Udp);
            assert_eq!(targets.display(now), Some(id), "it may be right back");
            assert_eq!(targets.display(now + LEFT_FOR), None);
            // Back: the same display, which was kept for it.
            connect(&shared, 0xd0, (2670, 1878));
            assert_eq!(targets.display(now + LEFT_FOR), Some(id));
        }
    }

    #[test]
    fn mirroring_follows_the_main_display() {
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, _ops) = fake_owner(&shared);
        let main = AtomicU32::new(MAIN);
        let mut targets = Targets::new(
            shared.clone(),
            &owner,
            Box::new(MemorySettings {
                next: Some(disabled()),
            }),
            Box::new(FakeLister::listed()),
            Box::new(|| {}),
            || main.load(Ordering::SeqCst),
        )
        .patient();
        connect(&shared, 0xd0, (2670, 1878));
        assert_eq!(targets.shown(Instant::now()), MAIN);
        main.store(4, Ordering::SeqCst);
        assert_eq!(targets.shown(Instant::now()), 4);
        assert!(
            !targets.not_listed(4, Instant::now()),
            "nothing else is left"
        );
    }

    /// Stop ends capture, and the stopped transport never ends the session,
    /// so no capture pass or grace period would remove the display.
    fn connect_capture_then_stop(
        shared: &SharedControl,
        owner: &DisplayOwner,
        ops: &mpsc::Receiver<Op>,
    ) -> u32 {
        connect(shared, 0xd0, (2670, 1878));
        let mut capture = targets(
            shared,
            owner,
            Box::new(MemorySettings {
                next: Some(enabled()),
            }),
            FakeLister::listed(),
        );
        let id = capture.shown(Instant::now());
        assert_ne!(id, MAIN);
        assert!(matches!(
            ops.try_iter().collect::<Vec<_>>()[..],
            [Op::Create(_)]
        ));
        drop(capture);
        shared.stop();
        assert!(
            shared.client_connected(),
            "a stopped transport keeps the session"
        );
        id
    }

    #[test]
    fn switching_second_screen_off_while_stopped_removes_the_display() {
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops) = fake_owner(&shared);
        let id = connect_capture_then_stop(&shared, &owner, &ops);
        // The window's switch, with nothing capturing.
        static REVISIONS: AtomicU64 = AtomicU64::new(0);
        let off = REVISIONS.fetch_add(1, Ordering::SeqCst) + 1;
        switched_off(&owner, &REVISIONS, off);
        assert_eq!(ops.try_iter().collect::<Vec<_>>(), [Op::Remove(id)]);
    }

    #[test]
    fn an_off_request_overtaken_by_switching_on_keeps_the_new_display() {
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops) = fake_owner(&shared);
        static REVISIONS: AtomicU64 = AtomicU64::new(0);
        let next = || REVISIONS.fetch_add(1, Ordering::SeqCst) + 1;
        // Off (revision 1); its worker is slow to reach the owner.
        let off = next();
        // On (revision 2), and Start: capture selects a display.
        let _on = next();
        connect(&shared, 0xd0, (2670, 1878));
        let id = capture_again(&shared, &owner);
        assert_ne!(id, MAIN);
        assert!(matches!(
            ops.try_iter().collect::<Vec<_>>()[..],
            [Op::Create(_)]
        ));
        // Revision 1's request arrives at last: overtaken, it changes nothing.
        assert_eq!(
            owner.off_if_current(move || REVISIONS.load(Ordering::SeqCst) == off),
            Ok(false)
        );
        switched_off(&owner, &REVISIONS, off);
        assert_eq!(ops.try_iter().collect::<Vec<_>>(), []);
        assert_eq!(capture_again(&shared, &owner), id, "the same display");
        assert_eq!(ops.try_iter().collect::<Vec<_>>(), []);
        // The latest switch off still applies.
        let latest = next();
        switched_off(&owner, &REVISIONS, latest);
        assert_eq!(ops.try_iter().collect::<Vec<_>>(), [Op::Remove(id)]);
    }

    #[test]
    fn stopping_the_stream_removes_the_display_at_once_and_for_good() {
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops) = fake_owner(&shared);
        let id = connect_capture_then_stop(&shared, &owner, &ops);
        let stopped = Instant::now();
        after_stop(&owner);
        assert_eq!(ops.try_iter().collect::<Vec<_>>(), [Op::Remove(id)]);
        assert!(stopped.elapsed() < crate::virtual_display::MIN_GRACE);
        // Past the grace period the session still reads active, and the
        // owner, polling it, brings nothing back.
        std::thread::sleep(crate::virtual_display::MIN_GRACE + Duration::from_secs(1));
        assert!(shared.client_connected());
        assert_eq!(ops.try_iter().collect::<Vec<_>>(), []);
        // Starting again makes a new display.
        let mut capture = targets(
            &shared,
            &owner,
            Box::new(MemorySettings {
                next: Some(enabled()),
            }),
            FakeLister::listed(),
        );
        assert_ne!(capture.shown(Instant::now()), MAIN);
        assert!(matches!(
            ops.try_iter().collect::<Vec<_>>()[..],
            [Op::Create(_)]
        ));
    }

    /// The pipeline stopped in the machine's state, as the supervisor's
    /// `finish_pipeline_effect` applies it.
    fn apply(owner: &DisplayOwner, machine: &crate::supervisor::Machine) {
        if crate::supervisor::stop_when_stopped(&machine.state).is_some() {
            after_stop(owner);
        }
    }

    fn capture_again(shared: &SharedControl, owner: &DisplayOwner) -> u32 {
        let mut capture = targets(
            shared,
            owner,
            Box::new(MemorySettings {
                next: Some(enabled()),
            }),
            FakeLister::listed(),
        );
        capture.shown(Instant::now())
    }

    #[test]
    fn an_automatic_restart_keeps_the_display_and_its_id() {
        use crate::supervisor::{Effect, Machine, Stage, StageOutcome};
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops) = fake_owner(&shared);
        let id = connect_capture_then_stop(&shared, &owner, &ops);
        let mut machine = Machine::new(1);
        let failed = Instant::now();
        let effect = machine.on_stage_exit(
            1,
            Stage::Encoder,
            &StageOutcome::Failed("encoder failed".into()),
            failed,
        );
        assert_eq!(effect, Effect::StopPipeline);
        apply(&owner, &machine);
        assert_eq!(
            machine.on_tick(failed + Duration::from_secs(1)),
            Effect::Start
        );
        machine.note_started(2);
        assert_eq!(capture_again(&shared, &owner), id);
        assert_eq!(ops.try_iter().collect::<Vec<_>>(), [], "kept, not remade");
    }

    #[test]
    fn stopping_from_the_window_removes_the_display() {
        use crate::control::SupervisorCommand;
        use crate::supervisor::{Effect, Machine};
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops) = fake_owner(&shared);
        let id = connect_capture_then_stop(&shared, &owner, &ops);
        let mut machine = Machine::new(1);
        let effect = machine.on_command(&SupervisorCommand::Stop);
        assert_eq!(effect, Effect::StopPipeline);
        apply(&owner, &machine);
        assert_eq!(ops.try_iter().collect::<Vec<_>>(), [Op::Remove(id)]);
    }

    #[test]
    fn giving_up_after_repeated_failures_removes_the_display() {
        use crate::supervisor::{Effect, Machine, Stage, StageOutcome, SupervisorState};
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops) = fake_owner(&shared);
        let id = connect_capture_then_stop(&shared, &owner, &ops);
        let mut machine = Machine::new(1);
        let start = Instant::now();
        let mut generation = 1;
        loop {
            let at = start + Duration::from_secs(generation);
            let effect = machine.on_stage_exit(
                generation,
                Stage::Capture,
                &StageOutcome::Failed("capture failed".into()),
                at,
            );
            assert_eq!(effect, Effect::StopPipeline);
            apply(&owner, &machine);
            if matches!(machine.state, SupervisorState::Failed { .. }) {
                break;
            }
            assert!(matches!(machine.state, SupervisorState::BackingOff { .. }));
            // Each automatic restart finds the same display.
            assert_eq!(ops.try_iter().collect::<Vec<_>>(), []);
            assert_eq!(capture_again(&shared, &owner), id);
            generation += 1;
            machine.note_started(generation);
        }
        assert_eq!(ops.try_iter().collect::<Vec<_>>(), [Op::Remove(id)]);
    }

    /// A lister whose answer can change, which can be slow, and which
    /// records how many calls ever ran at once.
    #[derive(Clone, Default)]
    struct Scripted {
        listed: Arc<AtomicBool>,
        checks: Arc<AtomicU32>,
        delay: Duration,
        running: Arc<AtomicU32>,
        most_at_once: Arc<AtomicU32>,
    }

    impl ContentLister for Scripted {
        fn is_listed(&self, _display_id: u32) -> Result<bool, CaptureFailure> {
            let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.most_at_once.fetch_max(running, Ordering::SeqCst);
            self.checks.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.delay);
            self.running.fetch_sub(1, Ordering::SeqCst);
            Ok(self.listed.load(Ordering::SeqCst))
        }
    }

    fn scripted_targets<'a>(
        shared: &SharedControl,
        owner: &'a DisplayOwner,
        lister: &Scripted,
        beats: Arc<parking_lot::Mutex<Vec<Instant>>>,
    ) -> Targets<'a> {
        let beat_shared = shared.clone();
        Targets::new(
            shared.clone(),
            owner,
            Box::new(MemorySettings {
                next: Some(enabled()),
            }),
            Box::new(lister.clone()),
            Box::new(move || {
                beats.lock().push(Instant::now());
                crate::capture::idle_heartbeat(&beat_shared, crate::clock::host_now_us() / 1000);
            }),
            || MAIN,
        )
        .patient()
    }

    fn longest_gap(start: Instant, beats: &[Instant], end: Instant) -> Duration {
        std::iter::once(start)
            .chain(beats.iter().copied())
            .chain(std::iter::once(end))
            .collect::<Vec<_>>()
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .max()
            .unwrap()
    }

    #[test]
    fn a_new_display_is_captured_once_screencapturekit_lists_it() {
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, _ops) = fake_owner(&shared);
        let lister = FakeLister::after(Some(3));
        let checks = lister.checks.clone();
        let mut targets = targets(
            &shared,
            &owner,
            Box::new(MemorySettings {
                next: Some(enabled()),
            }),
            lister,
        );
        connect(&shared, 0xd0, (2670, 1878));
        let start = Instant::now();
        let id = targets.shown(start);
        assert_ne!(id, MAIN);
        assert_eq!(checks.load(Ordering::SeqCst), 4);
        // Three pauses between answers, well inside the bound.
        assert!(start.elapsed() >= LIST_POLL * 3 && start.elapsed() < LIST_WAIT);
        assert_eq!(
            *shared.mac_second_screen.lock(),
            SecondScreenStatus::Active(id)
        );
        // Seen once, never asked again.
        targets.shown(Instant::now());
        assert_eq!(checks.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn a_slow_lister_reaches_the_mirror_fallback_in_four_seconds_with_heartbeats() {
        let shared = SharedControl::new(0, 15_000_000);
        let mut machine = crate::supervisor::Machine::new(1);
        let (owner, ops) = fake_owner(&shared);
        // Every call takes 10 s, longer than the 3 s watchdog.
        let lister = Scripted {
            delay: Duration::from_secs(10),
            ..Default::default()
        };
        let beats = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let mut targets = scripted_targets(&shared, &owner, &lister, beats.clone());
        connect(&shared, 0xd0, (2670, 1878));
        let start = Instant::now();
        assert_eq!(targets.shown(start), MAIN);
        let took = start.elapsed();
        assert!(
            took >= LIST_WAIT && took < LIST_WAIT + Duration::from_millis(500),
            "{took:?}"
        );
        let gap = longest_gap(start, &beats.lock(), Instant::now());
        assert!(gap < Duration::from_millis(500), "heartbeat gap {gap:?}");
        assert_eq!(
            crate::supervisor::wedge_reason_at(
                &shared,
                &mut machine,
                crate::clock::host_now_us() / 1000
            ),
            None,
            "the watchdog sees a live stage"
        );
        let SecondScreenStatus::NotCapturable(id) = *shared.mac_second_screen.lock() else {
            panic!("a clear status")
        };
        assert!(matches!(ops.try_recv(), Ok(Op::Create(_))));
        // The call still running is never joined by another, even when a
        // recheck falls due, and later passes do not wait for it.
        for later in [Duration::from_secs(1), LIST_RECHECK, LIST_RECHECK * 2] {
            let pass = Instant::now();
            assert_eq!(targets.shown(start + later), MAIN);
            assert!(pass.elapsed() < Duration::from_millis(100));
        }
        assert_eq!(lister.checks.load(Ordering::SeqCst), 1);
        assert_eq!(lister.most_at_once.load(Ordering::SeqCst), 1);
        assert!(ops.try_recv().is_err(), "the display is kept");
        let _ = id;
    }

    #[test]
    fn a_display_screencapturekit_never_lists_falls_back_to_mirroring_and_is_kept() {
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, ops) = fake_owner(&shared);
        let lister = Scripted::default();
        let beats = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let mut targets = scripted_targets(&shared, &owner, &lister, beats);
        connect(&shared, 0xd0, (2670, 1878));
        let start = Instant::now();
        // A bounded wait, asking every LIST_POLL, then the main display.
        assert_eq!(targets.shown(start), MAIN);
        assert!(start.elapsed() >= LIST_WAIT);
        // Let a call sent just before the deadline reach the lister.
        std::thread::sleep(Duration::from_millis(50));
        let asked = lister.checks.load(Ordering::SeqCst);
        // About one question per LIST_POLL plus a heartbeat slice.
        assert!((8..=17).contains(&asked), "{asked}");
        let Ok(Op::Create(_)) = ops.try_recv() else {
            panic!("the display was made")
        };
        let SecondScreenStatus::NotCapturable(id) = *shared.mac_second_screen.lock() else {
            panic!("a clear status")
        };
        // Until the recheck, capture stays on the main display and nothing
        // is asked.
        assert_eq!(targets.shown(start + Duration::from_secs(1)), MAIN);
        assert_eq!(lister.checks.load(Ordering::SeqCst), asked);
        // The recheck asks without waiting; once listed, the next pass
        // moves capture to the same display.
        lister.listed.store(true, Ordering::SeqCst);
        let pass = Instant::now();
        assert_eq!(targets.shown(start + LIST_RECHECK), MAIN);
        assert!(
            pass.elapsed() < Duration::from_millis(100),
            "rechecks do not wait"
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut chosen = MAIN;
        while chosen == MAIN && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
            chosen = targets.shown(start + LIST_RECHECK);
        }
        assert_eq!(chosen, id);
        assert_eq!(lister.checks.load(Ordering::SeqCst), asked + 1);
        assert!(ops.try_recv().is_err(), "kept, never removed or remade");
    }

    #[test]
    fn a_stream_that_cannot_find_the_virtual_display_mirrors_instead_of_failing() {
        let shared = SharedControl::new(0, 15_000_000);
        let (owner, _ops) = fake_owner(&shared);
        let mut targets = targets(
            &shared,
            &owner,
            Box::new(MemorySettings {
                next: Some(enabled()),
            }),
            FakeLister::listed(),
        );
        connect(&shared, 0xd0, (2670, 1878));
        let now = Instant::now();
        let id = targets.shown(now);
        // The stream start reports the display missing: ask again, and get
        // the main display, not a pipeline failure.
        assert!(targets.not_listed(id, now));
        assert_eq!(targets.shown(now), MAIN);
        assert_eq!(
            *shared.mac_second_screen.lock(),
            SecondScreenStatus::NotCapturable(id)
        );
        // The main display missing is a real failure.
        assert!(!targets.not_listed(MAIN, now));
    }

    /// Capture asks macOS about the screen whenever it fails: while the Mac
    /// is locked that is a pause, not a fault.
    #[test]
    fn a_failure_while_the_mac_is_locked_is_a_pause() {
        let shared = SharedControl::new(0, 15_000_000);
        connect(&shared, 0xd0, (2670, 1878));
        let run = |away| {
            AWAY.set(Some(away));
            crate::capture::sck::stream::capture_from(
                Worker::spawn("test-lookup", |_| {
                    Err(CaptureFailure::Failed("it broke".into()))
                }),
                &crate::capture::frame_slot().0,
                Publisher::live(&shared),
                &mut 0,
                &mut MainOnly(Watched::new(shared.clone())),
            )
            .unwrap_err()
        };
        let paused = run(Some(CaptureBlock::SecureDesktop));
        assert_eq!(
            paused.downcast_ref::<CaptureUnavailable>().map(|p| p.block),
            Some(CaptureBlock::SecureDesktop)
        );
        assert!(!run(None).is::<CaptureUnavailable>(), "a fault restarts it");
    }

    /// The device left during a pause: the window's sentence goes away once
    /// macOS says the pause is over, though nothing is captured.
    #[test]
    fn a_pause_ends_without_a_device() {
        let shared = SharedControl::new(0, 15_000_000);
        let block = || *shared.capture_block.lock();
        for pause in [
            CaptureBlock::SecureDesktop,
            CaptureBlock::NoDisplay,
            CaptureBlock::DisplayChanging,
            CaptureBlock::ScreenRecordingDenied,
        ] {
            note_capture_blocked(Publisher::live(&shared), pause);
            AWAY.set(Some(Some(CaptureBlock::SecureDesktop)));
            /// Unlocked at the fifth look, and stopped at the tenth.
            struct Nobody(SharedControl, u32, CaptureBlock);
            impl DisplayChoice for Nobody {
                fn display(&mut self, _: Instant) -> Option<u32> {
                    self.1 += 1;
                    match self.1 {
                        5 => {
                            assert_eq!(*self.0.capture_block.lock(), Some(self.2));
                            AWAY.set(Some(None));
                        }
                        10 => self.0.running.store(false, Ordering::SeqCst),
                        _ => {}
                    }
                    None
                }
                fn not_listed(&mut self, _: u32, _: Instant) -> bool {
                    false
                }
            }
            crate::capture::sck::stream::capture_from(
                Worker::spawn("test-lookup", |_| panic!("nothing is looked up")),
                &crate::capture::frame_slot().0,
                Publisher::live(&shared),
                &mut 0,
                &mut Nobody(shared.clone(), 0, pause),
            )
            .unwrap();
            assert_eq!(block(), None, "{pause:?}");
        }
    }
}
