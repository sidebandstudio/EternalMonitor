//! The host's v3 sessions: the session table of `eternal_wire::v3::host`,
//! the credential store behind it, and the v2 [`Session`] that runs each
//! committed session's stream.
//!
//! Sans-IO, like [`Session`]: the transport feeds it datagrams and time,
//! sends what it returns, hands its store jobs to the writer and feeds the
//! results back. Tests run the same jobs on a real store.
//!
//! - **Message 1, `SessionConfirm` and every sealed record** go to the
//!   session table. Cleartext v2 control never reaches [`Session`] for a v3
//!   session: a record's `session_id` travels in the clear, so a cleartext
//!   message naming it proves nothing. A v2 iPad's goes to [`Session`] as
//!   ever while the host takes both ([`Connections`]); a host that takes
//!   only v3 turns its HELLO2 away (`VersionUnsupported`, version 3).
//! - **One screen, one companion.** The session of an iPad that shows the
//!   screen runs in [`Session`]. Beside it, one device with another role has
//!   a session of its own here: it carries no picture, holds up nothing of
//!   the stream, and starts and ends alone.
//! - **The commit rule** (design §4.4). A `SessionConfirm` for a pending
//!   session is decided from the store's snapshot, in memory: a Finalize
//!   that would conflict is refused (the record is retired durably, then
//!   `SessionRefused` goes out with its tombstone); otherwise the session
//!   commits at once and [`Session`] starts streaming to it with an IDR. What
//!   the old session held is let go first, and only the streaming session's
//!   records reach [`Session`], so no late event of another can land. The
//!   timestamp and any Finalize are then written, and only after that does
//!   the `SessionConfirmAck` go out. The timestamp is used in memory at once,
//!   so a replayed message 1 is stale before the write lands (§4.4, "persist
//!   after cutover").
//! - **Application records.** A record's inner type below 0x40 is a v2
//!   control message with its v2 body: it's rebuilt and handed to
//!   [`Session`], with the record counter as its `msg_seq`. Everything
//!   [`Session`] answers a v3 session is sealed here, and its goodbye becomes
//!   the session table's sealed BYE.
//! - **Everything else for a v3 session** (video, sound, the pointer, news of
//!   the stream) is made as a v2 datagram that names it, and sealed as it
//!   leaves ([`seal`], in `TransportLinks`). What waits to be sent again, or
//!   for its turn on a cable, waits unsealed, so each copy goes under a
//!   counter of its own. The first message of a session is sealed with the
//!   device's key alone, so whoever gets that key later can read what an old
//!   one said (the name, the screen's size). What follows it stays sealed.
//! - **Without a scan.** A HELLO2 from an iPad that knows v3 and is on the
//!   cable of an unlocked PC, or was paired before v3, gets an [`Offer`]: the
//!   iPad pairs with it, as with a QR. This trusts the network once: the token
//!   and the offer pass in the clear, moments apart. Forgetting all iPads and
//!   pairing again with the code or the QR code puts that right.
//! - **With the typed code.** Both sides agree on a secret from it first
//!   ([`CodeHost`]). A wrong one counts against the budget it shares with v2,
//!   and a new one shows once an iPad paired.
//! - **An invitation ends** (QR code, offer, code) once a device used it, and
//!   whenever one is removed, with every pairing that isn't finished
//!   ([`V3Host::end_invitations`]).
//! - **Record operations.** Remove and Expire end the records' sessions
//!   and stop accepting their handshakes at once (step 1 of the
//!   invalidation procedure), then the store retires them. A Finalize that
//!   replaces a record does the same for the record it replaces.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eternal_credstore::{CredentialSnapshot, Finalize, StoreError};
use eternal_wire::camera::wire::{PIECE, SPARE};
use eternal_wire::v2::control::{
    parse_control, ByeReason, ControlHeader, ControlMessage, FailedReason, Hello2, HelloStatus,
    Offer, Pong, CONTROL_HEADER_SIZE, FEATURE_DECK, FEATURE_DEVICE_SETTINGS,
    FEATURE_SCREEN_CONTROLS, FEATURE_WANTS_INPUT, HOSTCAP_DECK, HOSTCAP_DEVICE_SETTINGS,
    HOSTCAP_KEYFRAME_PER_LOSS, HOSTCAP_MEDIA_SIZE, HOSTCAP_NACK, HOSTCAP_TABLET,
};
use eternal_wire::v2::{CommonPrefix, PacketType};
use eternal_wire::v3::code::{Answer, Ask, CodeHost, Refusal};
use eternal_wire::v3::cookie::CookieMode;
use eternal_wire::v3::host::{
    CloseReason, HostConfig, HostCredentials, HostOutput, HostSessions, PeerAddr, MAX_CREDENTIALS,
};
use eternal_wire::v3::pairing::{
    identity_mac, PairCredentials, PairOutput, PairingConfig, PairingHost, QrPayload, StoreResult,
};
use eternal_wire::v3::record::RECORD_OVERHEAD;
use eternal_wire::v3::wire::{
    media_body, Accept, Declined, HelloPayload, PairMethod, SlotStatus, RIGHT_CAMERA,
    RIGHT_CONTROLS, RIGHT_SCREEN, ROLE_COMPANION, ROLE_SCREEN, SEALED_MEDIA_EXTRA,
};
use eternal_wire::v3::{Id16, Key32, Random, Zeroizing, PROTOCOL_VERSION, SESSION_ID_FLAG};
use tracing::{info, warn};

use super::link::{LinkId, PeerId};
use super::session::{
    declined, tablet_cap, Actions, ConfigSource, Connections, EndReason, Goodbye, NotStreaming,
    Session, HEARTBEAT_INTERVAL, HOLD_LIMIT, LIVENESS_TIMEOUT, REPORT_INTERVAL_MS,
};
use crate::camera::wishes::Device;
use crate::pairing::NewPairing;

/// How long the PC shows one QR code: a scan at the end still has time to
/// pair.
const QR_SHOWN: Duration = Duration::from_secs(8 * 60);
/// How long the PC gives the same offer.
const OFFER_SHOWN: Duration = Duration::from_secs(30);
/// How long the iPad it is for has to pair with it, before another one may
/// get its place.
const OFFER_FIRST: Duration = Duration::from_secs(2);
/// How many iPads may pair with an offer at the same time.
const OFFERS: usize = 4;
/// Pairings that offers on the network leave free, for the QR code, the typed
/// code and the cable.
const KEPT_FREE: usize = 8;

impl PeerAddr for PeerId {
    type Bucket = (LinkId, Option<IpAddr>);

    /// The link and the source IP, as [`std::net::SocketAddr`]'s bucket.
    fn rate_bucket(&self) -> Self::Bucket {
        (self.link, self.addr.map(|addr| addr.rate_bucket()))
    }

    /// The link, then the source's IP and port if it has one.
    fn cookie_input(&self) -> Vec<u8> {
        let mut out = match self.link {
            LinkId::Udp => vec![0],
            LinkId::Usb { device_id } => [&[1][..], &device_id.to_le_bytes()].concat(),
            LinkId::Browser { id } => [&[2][..], &id.to_le_bytes()].concat(),
        };
        if let Some(addr) = self.addr {
            out.extend(addr.cookie_input());
        }
        out
    }
}

/// How often pending records are checked for expiry.
const EXPIRE_CHECK: Duration = Duration::from_secs(60);

/// The session table's settings on the host. A live session is ended by
/// [`Session`]'s own liveness rule (on hold after 3 s, ended after the hold
/// limit), so the table's timeout is the hold limit: an iPad whose uplink
/// stalls while it still decodes keeps its keys as long as v2 keeps its
/// session.
pub fn host_config(host_id: Id16) -> HostConfig {
    HostConfig {
        liveness_timeout: HOLD_LIMIT,
        ..HostConfig::new(host_id)
    }
}

/// Durable work for the store's one writer, in the order handed out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreJob {
    /// A session committed: persist its timestamp, then Finalize a pending
    /// record.
    Commit {
        dev_id: Id16,
        session_id: u32,
        timestamp_us: u64,
        finalize: bool,
        /// The record that Finalize retires, invalid in memory until this
        /// job is done.
        retires: Option<Id16>,
    },
    /// A Finalize that conflicts: it retires the record, if it still
    /// conflicts once the jobs ahead of it are done.
    Retire { dev_id: Id16, session_id: u32 },
    /// Remove, by the host user.
    Remove { dev_ids: Vec<Id16> },
    /// Expire the pending records at least 7 days old at `now_s`; `dev_ids`
    /// are those this host ended at step 1.
    Expire { now_s: u64, dev_ids: Vec<Id16> },
    /// Pairing step 5: add the pending record the iPad confirmed it stored.
    AddPending {
        dev_id: Id16,
        slot_id: Id16,
        key: SecretKey,
        replaces: Option<Id16>,
        device_name: String,
        rights: u8,
        now_s: u64,
    },
}

/// A record key in a job. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretKey(pub Box<Zeroizing<Key32>>);

impl std::fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretKey(..)")
    }
}

impl StoreJob {
    /// The records this job holds invalid in memory until it's done.
    fn holds(&self) -> &[Id16] {
        match self {
            Self::Commit { retires, .. } => retires.as_slice(),
            Self::Retire { .. } | Self::AddPending { .. } => &[],
            Self::Remove { dev_ids } | Self::Expire { dev_ids, .. } => dev_ids,
        }
    }
}

/// A job's result. `Debug` leaves the snapshot out.
pub struct JobDone {
    pub job: StoreJob,
    pub result: Result<Option<Finalize>, StoreError>,
    /// The store's snapshot after it (and after any reopen it needed).
    pub snapshot: Arc<CredentialSnapshot>,
    /// The store failed and couldn't be reopened: no pairing can be used
    /// until the host restarts.
    pub closed: bool,
}

impl std::fmt::Debug for JobDone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobDone")
            .field("job", &self.job)
            .field("result", &self.result)
            .finish_non_exhaustive()
    }
}

/// Runs `job` on the store. Used by the writer thread and by tests.
pub fn run_job<D: eternal_credstore::Disk, K: eternal_credstore::Keyring>(
    store: &mut eternal_credstore::CredentialStore<D, K>,
    job: StoreJob,
) -> JobDone {
    let result = match &job {
        StoreJob::Commit {
            dev_id,
            timestamp_us,
            finalize,
            ..
        } => store
            .persist_timestamp(dev_id, *timestamp_us)
            .and_then(|()| finalize.then(|| store.finalize(dev_id)).transpose()),
        // Only while it still conflicts: a Finalize ahead of it that failed
        // may have left the slot as it was.
        StoreJob::Retire { dev_id, .. } if store.would_conflict(dev_id) => {
            store.finalize(dev_id).map(Some)
        }
        StoreJob::Retire { .. } => Ok(None),
        StoreJob::Remove { dev_ids } => store.remove(dev_ids).map(|()| None),
        StoreJob::Expire { now_s, .. } => store.expire(*now_s).map(|_| None),
        StoreJob::AddPending {
            dev_id,
            slot_id,
            key,
            replaces,
            device_name,
            rights,
            now_s,
        } => store
            .add_pending(
                eternal_credstore::NewRecord {
                    dev_id: *dev_id,
                    slot_id: *slot_id,
                    key: key.0.clone(),
                    replaces: *replaces,
                    device_name: device_name.clone(),
                    rights: *rights,
                },
                *now_s,
            )
            .map(|()| None),
    };
    JobDone {
        job,
        result,
        snapshot: store.snapshot(),
        closed: false,
    }
}

/// After a job that failed in a way only a reopen settles (`NeedsReopen`, an
/// I/O error), reopens the store, as the writer does: the open finishes or
/// undoes whatever the failed operation left. `done` then carries the
/// reopened store's snapshot, or `closed` with an empty one if it can't
/// reopen. `store` is `None` once closed; later jobs fail with
/// `NeedsReopen`.
pub fn settle<D: eternal_credstore::Disk, K: eternal_credstore::Keyring>(
    store: &mut Option<eternal_credstore::CredentialStore<D, K>>,
    done: &mut JobDone,
    rng: Box<dyn Random + Send>,
) {
    if matches!(
        done.result,
        Err(StoreError::NeedsReopen | StoreError::Io(_))
    ) {
        if let Some(failed) = store.take() {
            let (disk, keyring) = failed.into_parts();
            match eternal_credstore::CredentialStore::open(disk, keyring, rng) {
                Ok((reopened, report)) => {
                    info!(recovery = ?report.recovery, "Credential store reopened");
                    *store = Some(reopened);
                }
                Err(error) => {
                    warn!(%error, "Credential store could not reopen; pairings are unavailable");
                }
            }
        }
    }
    match store {
        Some(open) => done.snapshot = open.snapshot(),
        None => {
            done.snapshot = Arc::default();
            done.closed = true;
        }
    }
}

/// Runs `job` on `store`, or fails it with `NeedsReopen` once the store is
/// closed, then [`settle`]s.
pub fn run_and_settle<D: eternal_credstore::Disk, K: eternal_credstore::Keyring>(
    store: &mut Option<eternal_credstore::CredentialStore<D, K>>,
    job: StoreJob,
    rng: impl FnOnce() -> Box<dyn Random + Send>,
) -> JobDone {
    let mut done = match store.as_mut() {
        Some(open) => run_job(open, job),
        None => JobDone {
            job,
            result: Err(StoreError::NeedsReopen),
            snapshot: Arc::default(),
            closed: true,
        },
    };
    if !done.closed {
        settle(store, &mut done, rng());
    }
    done
}

/// Whether the host can use its pairings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pairings {
    Ready,
    /// The store couldn't open (its keyring can't be read, or the disk
    /// failed). Nothing was changed; no iPad can connect until it opens.
    Unavailable(String),
    /// macOS keeps the keyring only for a copy signed for it, and this one
    /// isn't.
    Unsigned,
}

/// What the session table reads: the store's snapshot, with what changed in
/// memory since it was taken.
struct Credentials {
    allowed_rights: u8,
    deck_enabled: bool,
    input_enabled: bool,
    snapshot: Arc<CredentialSnapshot>,
    accept: Accept,
    /// Records invalid in memory since step 1 of their invalidation, with
    /// how many queued jobs hold each: a job releases only its own hold.
    invalid: HashMap<Id16, usize>,
    /// Committed timestamps not yet in the snapshot.
    timestamps: HashMap<Id16, u64>,
}

#[cfg(target_os = "linux")]
pub(crate) fn update_linux_access(shared: &crate::control::SharedControl) {
    if let Some(host) = &shared.linux {
        if let Some(runtime) = shared.v3.lock().as_mut() {
            runtime.host.creds.linux_access(host);
        }
        // Authorize the next handshake with the new policy. End a live
        // stream before it can continue using the old input grant.
        shared.disconnect_ipad();
    }
}

impl Credentials {
    #[cfg(target_os = "linux")]
    fn linux_access(&mut self, linux: &crate::capture::linux::Host) {
        let options = linux.permissions();
        self.allowed_rights = RIGHT_SCREEN;
        if options.input || options.pen || options.deck {
            self.allowed_rights |= RIGHT_CONTROLS;
        }
        if options.camera {
            self.allowed_rights |= RIGHT_CAMERA;
        }
        self.deck_enabled = options.deck;
        self.input_enabled = options.input || options.pen;
    }

    /// What the device may do. One that was paired while there were only the
    /// first two rights has the third with them.
    fn rights(&self, dev_id: &Id16) -> u8 {
        let rights = self.snapshot.rights(dev_id);
        let granted = if rights == RIGHT_SCREEN | RIGHT_CONTROLS {
            rights | RIGHT_CAMERA
        } else {
            rights
        };
        granted & self.allowed_rights
    }
}

impl HostCredentials for Credentials {
    fn key(&self, dev_id: &Id16) -> Option<Zeroizing<Key32>> {
        if self.invalid.contains_key(dev_id) {
            return None;
        }
        self.snapshot.key(dev_id)
    }

    fn last_committed_timestamp(&self, dev_id: &Id16) -> u64 {
        self.snapshot
            .last_committed_timestamp(dev_id)
            .max(self.timestamps.get(dev_id).copied().unwrap_or(0))
    }

    fn accept_template(&self, dev_id: &Id16, hello: &HelloPayload) -> Accept {
        let mut accept = self.accept.clone();
        if accept.host_caps & HOSTCAP_TABLET != 0 {
            accept.host_caps &= !HOSTCAP_TABLET;
            accept.host_caps |= tablet_cap(hello.feature_caps);
        }
        accept.slot_status = HostCredentials::slot_status(self, dev_id);
        accept.rights = self.rights(dev_id);
        if !self.deck_enabled {
            accept.host_caps &= !HOSTCAP_DECK;
        }
        if accept.rights & RIGHT_CONTROLS == 0 {
            accept.host_caps &= !(HOSTCAP_DECK | HOSTCAP_DEVICE_SETTINGS);
        }
        accept
    }

    fn slot_status(&self, dev_id: &Id16) -> SlotStatus {
        self.snapshot.slot_status(dev_id)
    }
}

/// A Finalize the writer hasn't finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Queued {
    dev_id: Id16,
    slot: Option<Id16>,
}

impl PairCredentials for Credentials {
    fn active_in_slot(&self, slot_id: &Id16) -> Option<(Id16, Zeroizing<Key32>)> {
        let active = self.snapshot.active_in(slot_id)?;
        // A record on its way out proves nothing.
        Some((active, self.key(&active)?))
    }

    fn slot_status(&self, dev_id: &Id16) -> SlotStatus {
        self.snapshot.slot_status(dev_id)
    }
}

/// Why the pairing window can't open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingClosed {
    /// The store can't be used.
    Unavailable,
    /// The host holds as many records as it may; remove one first.
    Full,
}

/// A live v3 session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Live {
    dev_id: Id16,
    session_id: u32,
}

/// What a device paired with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Qr,
    Code,
    /// An offer for its v2 token, to the device with this number.
    Token(u64),
    /// An offer on the cable.
    Cable(u64),
}

/// Pairing with an [`Offer`], for one iPad, whatever address it answers from.
struct Offers {
    pairing: PairingHost<PeerId>,
    /// The open one, the v2 token it is for, and since when it's given.
    shown: Option<(Offer, Option<Id16>, Instant)>,
    /// The iPad it is for, and where that asked from. Anyone can say its
    /// number, but gets a place of their own.
    device: (u64, Option<PeerId>),
    /// When it asked last.
    asked: Option<Instant>,
}

impl Offers {
    /// The offer for the iPad `device` at `from`, a new one if there is none
    /// that it can still use. That takes the place of the oldest one that no
    /// iPad paired with. `None` while each of them is too new for that.
    fn give<'a>(
        places: &'a mut [Self],
        (device, from): (u64, PeerId),
        token: Option<Id16>,
        host_name: &str,
        at: Duration,
        now: Instant,
    ) -> Option<&'a Offer> {
        let asks = |place: &Self| {
            let asked = place.device.1.map(|asked| asked.rate_bucket());
            place.device.0 == device && asked == Some(from.rate_bucket())
        };
        let its_own = places.iter().position(|place| {
            asks(place)
                && place.pairing.is_open()
                && place.shown.as_ref().is_some_and(|(_, held, since)| {
                    *held == token && now.saturating_duration_since(*since) < OFFER_SHOWN
                })
        });
        let place = match its_own {
            Some(own) => &mut places[own],
            None => {
                let place = places
                    .iter_mut()
                    .filter(|place| !place.is_taken(at, now))
                    .min_by_key(|place| {
                        let since = place.shown.as_ref().map(|(_, _, since)| *since);
                        (place.pairing.is_open(), since)
                    })?;
                place.pairing.set_host_name(host_name);
                let offer = place.pairing.offer(at, token.as_ref());
                place.device = (device, Some(from));
                place.shown = Some((offer, token, now));
                place
            }
        };
        place.asked = Some(now);
        place.shown.as_ref().map(|(offer, ..)| offer)
    }

    /// The iPad it is for may still pair with it, or is just being stored.
    fn is_taken(&self, at: Duration, now: Instant) -> bool {
        let is_new = |asked| now.saturating_duration_since(asked) < OFFER_FIRST;
        self.pairing.is_storing(at) || self.pairing.is_open() && self.asked.is_some_and(is_new)
    }

    /// Whether only an iPad with the v2 token can use it.
    fn needs_token(&self) -> bool {
        matches!(&self.shown, Some((_, Some(_), _)))
    }

    fn close(&mut self) {
        self.pairing.close();
        self.shown = None;
    }
}

pub struct V3Host {
    sessions: HostSessions<PeerId>,
    creds: Credentials,
    pairings: Pairings,
    /// The one [`Session`] streams to.
    streaming: Option<Live>,
    /// The one of the device beside the screen.
    companion: Option<Live>,
    /// Jobs for the writer, oldest first.
    outbox: VecDeque<StoreJob>,
    /// What devices said about their camera, for [`on_datagram`] to hand on.
    from_camera: Vec<(Device, u8, Vec<u8>)>,
    /// The same of their microphone, each with its record's counter.
    #[cfg(any(windows, target_os = "linux"))]
    from_mic: Vec<(u32, u64, u8, Vec<u8>)>,
    /// QR pairing: the window and the pairing in flight.
    pairing: PairingHost<PeerId>,
    /// The QR shown before this one, for a scan just before it changed.
    pairing_before: PairingHost<PeerId>,
    /// The QR the PC shows, and until when.
    qr: Option<(QrPayload, Instant)>,
    offers: [Offers; OFFERS],
    /// Those to iPads on the cable: one that moves over Wi-Fi meanwhile keeps
    /// its own.
    cable_offers: [Offers; OFFERS],
    /// Pairing with the typed code.
    codes: CodeHost<PeerId>,
    /// Records the writer is adding.
    adding: Vec<Id16>,
    /// Makes up what [`shown_key`](Self::shown_key) shows for a key the PC
    /// doesn't have.
    no_key: Zeroizing<Key32>,
    /// A job came back with the store closed: it stays closed until the
    /// host restarts.
    store_closed: bool,
    /// Finalizes handed to the writer and not yet done, oldest first: each
    /// record, its slot, and the record it retires. Conflicts and expiry
    /// are decided against these as well as the snapshot.
    queued: Vec<Queued>,
    origin: Instant,
    /// The wall clock at `origin`, in µs since the Unix epoch.
    wall_origin_us: u64,
    next_expire_check: Instant,
    expiring: bool,
}

/// Microseconds since the Unix epoch.
pub fn wall_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX))
}

impl V3Host {
    /// `snapshot` is the opened store's, or `None` when it couldn't open
    /// (`pairings` says why). `wall_us` is the wall clock at `now` ([`wall_us`]).
    pub fn new(
        host_id: Id16,
        snapshot: Option<Arc<CredentialSnapshot>>,
        pairings: Pairings,
        rng: Box<dyn Random + Send>,
        now: Instant,
        wall_us: u64,
    ) -> Self {
        Self::with_cookies(
            host_id,
            snapshot,
            pairings,
            rng,
            now,
            wall_us,
            CookieMode::UnderLoad,
        )
    }

    /// [`new`](Self::new), with message 1's cookies required as `cookies`
    /// says on both handshakes: tests run the cookie path with `Always`.
    pub(super) fn with_cookies(
        host_id: Id16,
        snapshot: Option<Arc<CredentialSnapshot>>,
        pairings: Pairings,
        rng: Box<dyn Random + Send>,
        now: Instant,
        wall_us: u64,
        cookies: CookieMode,
    ) -> Self {
        let mut config = host_config(host_id);
        config.cookies = cookies;
        let mut no_key = Zeroizing::new([0; 32]);
        eternal_wire::v3::SystemRandom::default().fill(no_key.as_mut());
        let pairing = |method| {
            PairingHost::new(
                PairingConfig {
                    method,
                    cookies,
                    ..PairingConfig::default()
                },
                host_id,
                env!("CARGO_PKG_VERSION"),
                "",
                Box::new(eternal_wire::v3::SystemRandom::default()),
            )
        };
        let offers = || {
            std::array::from_fn(|_| Offers {
                pairing: pairing(PairMethod::Offer),
                shown: None,
                device: (0, None),
                asked: None,
            })
        };
        Self {
            sessions: HostSessions::new(config, rng, Duration::ZERO, wall_us),
            creds: Credentials {
                allowed_rights: u8::MAX,
                deck_enabled: true,
                input_enabled: true,
                snapshot: snapshot.unwrap_or_default(),
                accept: Accept::default(),
                invalid: HashMap::new(),
                timestamps: HashMap::new(),
            },
            pairings,
            streaming: None,
            companion: None,
            outbox: VecDeque::new(),
            from_camera: Vec::new(),
            #[cfg(any(windows, target_os = "linux"))]
            from_mic: Vec::new(),
            pairing: pairing(PairMethod::Qr),
            pairing_before: pairing(PairMethod::Qr),
            qr: None,
            offers: offers(),
            cable_offers: offers(),
            codes: CodeHost::new(
                PairingConfig::default(),
                host_id,
                env!("CARGO_PKG_VERSION"),
                Box::new(eternal_wire::v3::SystemRandom::default()),
            ),
            adding: Vec::new(),
            no_key,
            store_closed: false,
            queued: Vec::new(),
            origin: now,
            wall_origin_us: wall_us,
            next_expire_check: now,
            expiring: false,
        }
    }

    pub fn pairings(&self) -> &Pairings {
        &self.pairings
    }

    /// The store's current snapshot (for the host's list of records).
    pub fn snapshot(&self) -> Arc<CredentialSnapshot> {
        self.creds.snapshot.clone()
    }

    /// The session table, for tests.
    pub fn table(&self) -> &HostSessions<PeerId> {
        &self.sessions
    }

    /// Records held invalid in memory, for tests.
    pub fn held_invalid(&self) -> usize {
        self.creds.invalid.len()
    }

    /// The jobs for the writer, oldest first.
    pub fn take_jobs(&mut self) -> Vec<StoreJob> {
        self.outbox.drain(..).collect()
    }

    fn at(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.origin)
    }

    fn refresh_accept(&mut self, session: &Session, config: &impl ConfigSource) {
        let mut stream_config = config.stream_config();
        if let Some(info) = session.client_info() {
            stream_config.fps = crate::control::merge_fps(
                u32::from(stream_config.fps),
                u32::from(info.preferred_fps),
            ) as u16;
        }
        self.creds.accept = Accept {
            session_id: 0,
            heartbeat_interval_ms: HEARTBEAT_INTERVAL.as_millis() as u16,
            report_interval_ms: REPORT_INTERVAL_MS,
            liveness_timeout_ms: LIVENESS_TIMEOUT.as_millis() as u16,
            stream_config,
            // Every v3 iPad knows these.
            host_caps: config.host_caps()
                | HOSTCAP_DECK
                | if config.tablet_mode() {
                    HOSTCAP_TABLET
                } else {
                    HOSTCAP_NACK | HOSTCAP_KEYFRAME_PER_LOSS | HOSTCAP_MEDIA_SIZE
                },
            host_name: config.host_name(),
            slot_status: SlotStatus::default(),
            rights: 0,
            more: config.more(),
        };
    }

    /// Handles one inbound datagram. `None` for one that is not v3's and that
    /// [`Session`] may see as it is (see [`handle_v2`]): a HELLO2, and any
    /// other v2 message while the host takes v2, unless it names a v3
    /// session.
    pub fn handle_datagram(
        &mut self,
        session: &mut Session,
        source: PeerId,
        datagram: &[u8],
        config: &impl ConfigSource,
        now: Instant,
    ) -> Option<Actions> {
        use eternal_wire::v3::wire::{classify, V3Kind};
        let mut actions = Actions::default();
        let kind = classify(datagram);
        if kind == V3Kind::Other {
            if let Ok((_, ControlMessage::Identify(asked))) = parse_control(datagram) {
                // Which PC this is. The v2 token shows it only while the host
                // takes v2.
                let key = asked.dev_id.map(|dev_id| self.shown_key(&dev_id));
                let shows = match &key {
                    Some(key) => key.is_some(),
                    None => session.connections() == Connections::Both,
                };
                if shows {
                    let key = key.flatten();
                    actions = session.answer_identify(source, asked, key.as_deref(), config, now);
                }
                return Some(actions);
            }
            if let Ok(ask) = Ask::parse(datagram) {
                let answer = self.answer_code(session, source, ask, config, now);
                actions
                    .replies
                    .extend(answer.map(|answer| (source, answer)));
                return Some(actions);
            }
            let control = split_control(datagram);
            let hello = control.is_some_and(|(kind, ..)| kind == PacketType::Hello2 as u8);
            let names_v3 = control.is_some_and(|(_, id, _)| id & SESSION_ID_FLAG != 0);
            if let Some(answer) = hello
                .then(|| self.answer_hello(session, source, datagram, config, now))
                .flatten()
            {
                return Some(answer);
            }
            // On the cable an iPad also says that it stays disconnected.
            let call = source.link.is_usb()
                && control.is_some_and(|(kind, ..)| kind == PacketType::Call as u8);
            let v2 = hello || call || session.connections() == Connections::Both && !names_v3;
            return (!v2).then_some(actions);
        }
        let at = self.at(now);
        // Pairing only while the store can take its write; otherwise its
        // datagrams fall through and are dropped.
        let method = (kind == V3Kind::Handshake1)
            .then(|| eternal_wire::v3::wire::extension_tag(datagram).and_then(PairMethod::of_tag))
            .flatten();
        if method == Some(PairMethod::Offer) && config.locked() {
            // Somebody has to be there, unless the iPad was paired before.
            let offers = self.cable_offers.iter_mut();
            offers
                .filter(|offer| !offer.needs_token())
                .for_each(Offers::close);
        }
        let record = (kind == V3Kind::Sealed)
            .then(|| eternal_wire::v3::record::RecordHeader::parse(datagram).ok())
            .flatten()
            .map(|header| header.session_id);
        if self.pairings == Pairings::Ready {
            self.close_used_offers(config, at);
            if method == Some(PairMethod::Code) {
                let code = self.code_for(source, config, now);
                let heard = self
                    .codes
                    .handle_msg1(at, &source, datagram, code, &self.creds);
                if let (Some(exchange), Some(pairing)) = (heard.wrong, config.pairing()) {
                    pairing.lock().wrong_code(source, exchange, now);
                }
                self.apply_pairing(heard.out, config, now, &mut actions);
                return Some(actions);
            }
            let mut out = Vec::new();
            let mut taken = false;
            let offers = self.offers.iter_mut().chain(&mut self.cable_offers);
            for pairing in [
                &mut self.pairing,
                &mut self.pairing_before,
                &mut self.codes.pairing,
            ]
            .into_iter()
            .chain(offers.map(|offer| &mut offer.pairing))
            {
                // A message 1 doesn't say which QR it is for.
                if method == Some(pairing.method())
                    || record.is_some() && record == pairing.session_id()
                {
                    out.extend(pairing.handle_datagram(at, &source, datagram, &self.creds));
                    taken = true;
                }
            }
            if taken {
                self.apply_pairing(out, config, now, &mut actions);
                return Some(actions);
            }
        }
        if kind == V3Kind::Handshake1 {
            // Message 2 carries the host's HelloAck fields.
            self.refresh_accept(session, config);
        }
        let out = self
            .sessions
            .handle_datagram(at, &source, datagram, &self.creds);
        self.follow_peer(session, &mut actions);
        self.apply(session, out, config, now, &mut actions);
        Some(actions)
    }

    /// What the PC shows an iPad that asks about the key `dev_id`: that key.
    /// Without it the iPad gets a proof all the same, which isn't one. Then it
    /// knows that the PC is there, and nobody else can tell the two apart.
    /// None while the PC doesn't know whether it has the key.
    fn shown_key(&self, dev_id: &Id16) -> Option<Zeroizing<Key32>> {
        self.creds.key(dev_id).or_else(|| {
            let knows = self.pairings == Pairings::Ready && !self.adding.contains(dev_id);
            knows.then(|| Zeroizing::new(identity_mac(&self.no_key, dev_id)))
        })
    }

    /// Acts on the pairing's outputs: answers go out as they are (sealed, or
    /// message 2), and a confirmed record goes to the writer.
    fn apply_pairing(
        &mut self,
        out: Vec<PairOutput<PeerId>>,
        config: &impl ConfigSource,
        now: Instant,
        actions: &mut Actions,
    ) {
        for output in out {
            match output {
                PairOutput::Send { to, datagram } => actions.replies.push((to, datagram)),
                PairOutput::Store(pending) => {
                    self.adding.push(pending.dev_id);
                    self.outbox.push_back(StoreJob::AddPending {
                        dev_id: pending.dev_id,
                        slot_id: pending.slot_id,
                        key: SecretKey(pending.key),
                        replaces: pending.replaces,
                        device_name: pending.device_name,
                        rights: pending.rights,
                        now_s: self.wall_s(now),
                    });
                }
                PairOutput::Paired {
                    dev_id,
                    device_name,
                    ..
                } => {
                    info!(device = %device_name, "Paired an iPad: it can connect now");
                    if let Some(pairing) = config.pairing() {
                        pairing.lock().paired(NewPairing {
                            name: device_name,
                            slot: self.creds.snapshot.slot_of(&dev_id),
                        });
                    }
                }
            }
        }
    }

    /// The wall clock at `now`, in seconds since the Unix epoch.
    fn wall_s(&self, now: Instant) -> u64 {
        (self.wall_origin_us + u64::try_from(self.at(now).as_micros()).unwrap_or(0)) / 1_000_000
    }

    /// Opens the pairing window: a fresh QR for `addr`, where the host
    /// listens. Any earlier QR stops working. Refused while the store can't
    /// be used, or when the host already holds as many records as it may.
    pub fn open_pairing(
        &mut self,
        now: Instant,
        addr: std::net::SocketAddr,
        host_name: &str,
    ) -> Result<QrPayload, PairingClosed> {
        if self.pairings != Pairings::Ready {
            return Err(PairingClosed::Unavailable);
        }
        if self.creds.snapshot.len() >= MAX_CREDENTIALS {
            return Err(PairingClosed::Full);
        }
        self.pairing.set_host_name(host_name);
        Ok(self.pairing.open(self.at(now), addr))
    }

    /// What the PC's QR code says for `addr`: the open one, or a fresh one
    /// once an iPad paired with it, it has little time left, or it's for
    /// another address. `v2_token` is for an iPad that doesn't know v3.
    pub fn qr_link(
        &mut self,
        now: Instant,
        addr: std::net::SocketAddr,
        host_name: &str,
        v2_token: Option<Id16>,
    ) -> Result<Zeroizing<String>, PairingClosed> {
        let shown = self.qr.take().filter(|(qr, until)| {
            qr.addr == addr
                && self.pairing.is_open()
                && (now < *until || self.pairing.in_flight(self.at(now)))
        });
        let (mut qr, until) = match shown {
            Some(shown) => shown,
            None => {
                std::mem::swap(&mut self.pairing, &mut self.pairing_before);
                (self.open_pairing(now, addr, host_name)?, now + QR_SHOWN)
            }
        };
        qr.v2_token = v2_token;
        let link = qr.encode();
        self.qr = Some((qr, until));
        Ok(link)
    }

    /// What the host tells an iPad on its HELLO2 here. `None` leaves that to
    /// [`Session`].
    fn answer_hello(
        &mut self,
        session: &mut Session,
        source: PeerId,
        datagram: &[u8],
        config: &impl ConfigSource,
        now: Instant,
    ) -> Option<Actions> {
        let Ok((_, ControlMessage::Hello2(hello))) = parse_control(datagram) else {
            return None;
        };
        if let Some(offer) = self.offer_for(session, source, &hello, config, now) {
            return Some(Actions {
                replies: vec![(source, offer)],
                ..Actions::default()
            });
        }
        // The cable pairs an iPad without a code, so somebody has to be there.
        let known = config
            .pairing()
            .is_none_or(|pairing| pairing.lock().is_paired(&hello));
        if known || !source.link.is_usb() || !config.locked() {
            return None;
        }
        let v2 = session.connections() == Connections::Both;
        if hello.proto_max < PROTOCOL_VERSION && !v2 {
            return None;
        }
        let locked = NotStreaming::Failed(FailedReason::Locked);
        let len = Some(datagram.len());
        Some(session.answer_not_streaming(source, locked, &hello, len, config, now))
    }

    /// The answer to a HELLO2 from an iPad that knows v3 and may have it: one
    /// on the cable, or, while the host takes v2, one it is paired with. While
    /// too many others move it gets none, and connects as it did before.
    fn offer_for(
        &mut self,
        session: &Session,
        source: PeerId,
        hello: &Hello2,
        config: &impl ConfigSource,
        now: Instant,
    ) -> Option<Vec<u8>> {
        let over_cable = source.link.is_usb();
        let kept_free = if over_cable { 0 } else { KEPT_FREE };
        let open = self.pairings == Pairings::Ready
            && self.creds.snapshot.len() + kept_free < MAX_CREDENTIALS
            && session.open_to_v3(now).is_ok()
            && (over_cable || session.connections() == Connections::Both);
        if hello.proto_max < PROTOCOL_VERSION || !open {
            return None;
        }
        let locked = config.locked();
        let token = match config.pairing() {
            Some(pairing) => pairing.lock().offers(source, hello, locked)?,
            None if over_cable && locked => return None,
            None => None,
        };
        let at = self.at(now);
        let places = if over_cable {
            &mut self.cable_offers
        } else {
            &mut self.offers
        };
        let device = (hello.device_id, source);
        let offer = Offers::give(places, device, token, &config.host_name(), at, now)?;
        let offer = ControlMessage::Offer(Offer {
            client_nonce: hello.client_nonce,
            ..offer.clone()
        });
        Some(eternal_wire::v2::control::encode_control(0, 1, &offer))
    }

    /// The code an iPad at `source` may have typed, or why it can't pair with
    /// one.
    fn code_for(
        &self,
        source: PeerId,
        config: &impl ConfigSource,
        now: Instant,
    ) -> Result<u32, Refusal> {
        let pairing = config.pairing().ok_or(Refusal::Closed)?;
        let code = pairing.lock().code_for(source, now);
        code
    }

    /// The answer to an iPad that asks who this is, or whose user types the
    /// code. On the network the first ask has the window show that. The cable
    /// has no code: there an iPad only finds out whether it has a key for
    /// this PC.
    fn answer_code(
        &mut self,
        session: &mut Session,
        source: PeerId,
        ask: Ask,
        config: &impl ConfigSource,
        now: Instant,
    ) -> Option<Vec<u8>> {
        match (source.link, &ask) {
            (LinkId::Udp, _) | (LinkId::Usb { .. }, Ask::Who { .. }) => {}
            _ => return None,
        }
        match ask {
            Ask::Who { nonce } | Ask::Share { nonce, .. } if self.pairings != Pairings::Ready => {
                let why = Refusal::Closed;
                return Some(Answer::Refused { nonce, why }.encode());
            }
            Ask::Who { .. } if !source.link.is_usb() => {
                let beside = session.someone_asks(source, now);
                if let Some((session, pairing)) = beside.zip(config.pairing()) {
                    let ipads = &mut pairing.lock().ipads;
                    ipads.asks_beside(session, crate::ipads::now_s());
                }
            }
            Ask::Who { .. } | Ask::Share { .. } => {}
        }
        self.codes.pairing.set_host_name(&config.host_name());
        let code = self.code_for(source, config, now);
        self.codes.answer(self.at(now), &source, ask, code)
    }

    /// Closes the pairing window: its QR stops working, and the one before.
    pub fn close_pairing(&mut self) {
        self.pairing.close();
        self.pairing_before.close();
        self.qr = None;
    }

    /// A device paired this `way`: what it used ends, and the PC shows the
    /// next.
    fn used(&mut self, way: Way, dev_id: &Id16, config: &impl ConfigSource, now: Instant) {
        if way == Way::Qr {
            self.close_pairing();
        }
        let Some(pairing) = config.pairing() else {
            return;
        };
        let renewed = match way {
            Way::Token(device) => return self.moved(device, false, dev_id, config, now),
            Way::Cable(device) => return self.moved(device, true, dev_id, config, now),
            Way::Qr => pairing.lock().end_qr(now),
            Way::Code => pairing.lock().rotate_code(),
        };
        if let Err(error) = renewed {
            warn!(%error, "Could not renew what a device paired with");
        }
    }

    /// An iPad paired with an offer: each one moves once, whether or not it
    /// connects then.
    fn moved(
        &self,
        device: u64,
        over_cable: bool,
        dev_id: &Id16,
        config: &impl ConfigSource,
        now: Instant,
    ) {
        // With its token alone: nobody had to be there.
        let by_itself = !over_cable || config.locked();
        if let (Some(pairing), Some(slot)) = (config.pairing(), self.creds.snapshot.slot_of(dev_id))
        {
            let ipads = &mut pairing.lock().ipads;
            ipads.moved(device, &slot, self.wall_s(now));
            if by_itself {
                ipads.moved_with_token();
            }
        }
    }

    /// Ends the offers whose iPad has moved with another one, or that would be
    /// one too many ([`more_may_move`]), as soon as that one is confirmed.
    ///
    /// [`more_may_move`]: crate::ipads::Ipads::more_may_move
    fn close_used_offers(&mut self, config: &impl ConfigSource, at: Duration) {
        let cable = if config.locked() {
            &mut self.cable_offers[..]
        } else {
            &mut []
        };
        let places = || self.offers.iter().chain(cable.iter());
        if !places().any(|place| place.pairing.is_open()) {
            return;
        }
        let Some(pairing) = config.pairing() else {
            return;
        };
        let moving: Vec<u64> = places()
            .filter(|place| place.pairing.is_storing(at))
            .map(|place| place.device.0)
            .collect();
        let pairing = pairing.lock();
        let is_over = !pairing.ipads.more_may_move_beside(moving.len());
        for place in self.offers.iter_mut().chain(cable) {
            let device = place.device.0;
            let used = moving.contains(&device) || pairing.ipads.has_moved(device);
            if place.needs_token() && (is_over || used) {
                place.close();
            }
        }
    }

    /// The offers the PC gave last stop working.
    fn close_offers(&mut self) {
        let offers = self.offers.iter_mut().chain(&mut self.cable_offers);
        offers.for_each(Offers::close);
    }

    /// Ends every QR, offer and code exchange, and drops every pairing that
    /// isn't finished. Returns the records of those that are being written:
    /// they are to be removed.
    fn end_invitations(&mut self) -> Vec<Id16> {
        self.close_pairing();
        self.close_offers();
        self.codes.clear();
        self.pairing.abandon();
        self.pairing_before.abandon();
        let offers = self.offers.iter_mut().chain(&mut self.cable_offers);
        offers.for_each(|offer| offer.pairing.abandon());
        self.adding.clone()
    }

    /// The live session moved: [`Session`] and the media follow.
    fn follow_peer(&mut self, session: &mut Session, actions: &mut Actions) {
        let Some(streaming) = self.streaming else {
            return;
        };
        if let Some(peer) = self.sessions.live_peer(&streaming.dev_id).copied() {
            actions.merge(session.move_v3_peer(streaming.session_id, peer));
        }
    }

    /// Acts on the session table's outputs.
    fn apply(
        &mut self,
        session: &mut Session,
        out: Vec<HostOutput<PeerId>>,
        config: &impl ConfigSource,
        now: Instant,
        actions: &mut Actions,
    ) {
        let mut queue: VecDeque<HostOutput<PeerId>> = out.into();
        while let Some(output) = queue.pop_front() {
            match output {
                HostOutput::Send { to, datagram } => actions.replies.push((to, datagram)),
                HostOutput::ConfirmRequested { dev_id, session_id } => {
                    queue.extend(self.decide(session, dev_id, session_id, config, now));
                }
                HostOutput::ConfirmCancelled { .. } => {}
                HostOutput::Committed {
                    dev_id,
                    session_id,
                    replaced,
                    timestamp_us,
                    hello,
                    peer,
                } => {
                    let screen = hello.role == ROLE_SCREEN;
                    let served = if screen {
                        &mut self.streaming
                    } else {
                        &mut self.companion
                    };
                    if let Some(other) = served.take_if(|s| s.dev_id != dev_id) {
                        let at = self.at(now);
                        // The host ended it already (Disconnect, a stop)
                        // and its reason waits for the next tick: the iPad
                        // hears that reason, not a lost signal.
                        let said = screen && actions.goodbye.is_none();
                        let said = said
                            .then(|| self.seal_waiting_goodbye(session, other, at))
                            .flatten();
                        if said.is_some() {
                            actions.goodbye = said;
                        } else {
                            // The same iPad under another of its records is
                            // superseded; another iPad's session on hold
                            // gives up the stream.
                            let (close, end) = if self.same_slot(&other.dev_id, &dev_id) {
                                (CloseReason::Superseded, EndReason::Superseded)
                            } else {
                                (CloseReason::Liveness, EndReason::Liveness)
                            };
                            queue.extend(self.sessions.end(at, &other.dev_id, close));
                            actions.merge(session.end_v3(other.session_id, end, now));
                        }
                    }
                    let entry = self.creds.timestamps.entry(dev_id).or_insert(0);
                    *entry = (*entry).max(timestamp_us);
                    let finalize = self.creds.snapshot.is_pending(&dev_id)
                        && !self.queued.iter().any(|q| q.dev_id == dev_id);
                    let retires = finalize
                        .then(|| self.creds.snapshot.replaces(&dev_id))
                        .flatten();
                    if let Some(old) = retires {
                        // Step 1 for the record this one replaces.
                        queue.extend(self.invalidate(session, &[old], now, actions));
                    }
                    if finalize {
                        self.queued.push(Queued {
                            dev_id,
                            slot: self.creds.snapshot.slot_of(&dev_id),
                        });
                    }
                    self.outbox.push_back(StoreJob::Commit {
                        dev_id,
                        session_id,
                        timestamp_us,
                        finalize,
                        retires,
                    });
                    if screen {
                        if let (Some(pairing), Some(slot)) =
                            (config.pairing(), self.creds.snapshot.slot_of(&dev_id))
                        {
                            pairing
                                .lock()
                                .ipads
                                .moved(hello.device_id, &slot, self.wall_s(now));
                            // It may have been the last one.
                            self.next_expire_check = now;
                        }
                        #[cfg(target_os = "linux")]
                        let offered_deck = hello.feature_caps & FEATURE_DECK != 0
                            && self.creds.snapshot.rights(&dev_id) & RIGHT_CONTROLS != 0;
                        let hello = self.permitted(&dev_id, hello);
                        actions.merge(session.begin_v3(peer, session_id, &hello, config, now));
                        #[cfg(target_os = "linux")]
                        session.remember_deck_offer(session_id, offered_deck);
                        // The session it replaced in this pass is not a lost
                        // client: the stream goes on, to the new session, and
                        // `new_target` lets go of what the old one held.
                        actions.client_lost = false;
                        self.streaming = Some(Live { dev_id, session_id });
                    } else {
                        info!(%peer, session_id, device = %hello.device_name, "A device beside the screen connected");
                        if let Some(old) = replaced {
                            // The same device may have shown the screen.
                            actions.merge(session.end_v3(old, EndReason::Superseded, now));
                        }
                        self.companion = Some(Live { dev_id, session_id });
                    }
                }
                HostOutput::Deliver {
                    dev_id,
                    session_id,
                    counter,
                    inner_type,
                    body,
                } => {
                    let from = Live { dev_id, session_id };
                    #[cfg(any(windows, target_os = "linux"))]
                    if matches!(
                        inner_type,
                        eternal_wire::microphone::PCM
                            | eternal_wire::microphone::STOP
                            | eternal_wire::microphone::CAPABLE
                    ) {
                        // Never accept companion, replaced, or unprivileged sessions.
                        if self.streaming == Some(from) && self.camera_device(session_id).is_some()
                        {
                            self.from_mic.push((session_id, counter, inner_type, body));
                        }
                        continue;
                    }
                    if (PIECE..=SPARE).contains(&inner_type) {
                        if let Some(device) = self.camera_device(session_id) {
                            self.from_camera.push((device, inner_type, body));
                        }
                        continue;
                    }
                    if self.companion == Some(from) {
                        if self.hear_companion(from, inner_type, &body, actions) {
                            let at = self.at(now);
                            queue.extend(self.sessions.end(at, &dev_id, CloseReason::PeerBye));
                        }
                        continue;
                    }
                    if self.streaming != Some(from) {
                        continue;
                    }
                    let Some(source) = self.sessions.live_peer(&dev_id).copied() else {
                        continue;
                    };
                    let Some(datagram) = rebuild_control(inner_type, session_id, counter, &body)
                    else {
                        continue;
                    };
                    match eternal_wire::v2::control::parse_control(&datagram) {
                        Ok((_, ControlMessage::Hello2(_))) | Err(_) => {}
                        Ok((header, message)) => {
                            let delivered = session.handle_datagram(
                                source,
                                &header,
                                message,
                                datagram.len(),
                                config,
                                now,
                            );
                            actions.merge(delivered);
                        }
                    }
                }
                HostOutput::Closed {
                    dev_id,
                    session_id,
                    reason,
                } => {
                    let closed = Live { dev_id, session_id };
                    if self.companion.take_if(|c| *c == closed).is_some() {
                        info!(session_id, ?reason, "The device beside the screen left");
                    }
                    if self.streaming == Some(closed) {
                        self.streaming = None;
                        let reason = match reason {
                            CloseReason::Superseded => EndReason::Superseded,
                            CloseReason::Revoked => EndReason::Revoked,
                            CloseReason::Liveness => EndReason::Liveness,
                            CloseReason::Shutdown | CloseReason::Host(_) => EndReason::Shutdown,
                            CloseReason::PeerBye => EndReason::Goodbye(ByeReason::UserDisconnect),
                            CloseReason::Expired | CloseReason::Exhausted => EndReason::Liveness,
                        };
                        if reason != EndReason::Superseded {
                            actions.merge(session.end_v3(session_id, reason, now));
                        }
                    }
                }
            }
        }
        self.seal(session, now, actions);
    }

    /// The commit rule's decision, from memory alone.
    fn decide(
        &mut self,
        session: &Session,
        dev_id: Id16,
        session_id: u32,
        config: &impl ConfigSource,
        now: Instant,
    ) -> Vec<HostOutput<PeerId>> {
        let at = self.at(now);
        if self.pairings != Pairings::Ready {
            return Vec::new();
        }
        if self.would_conflict(&dev_id) {
            if self.sessions.prepare_refusal(at, &dev_id, session_id) {
                info!(
                    session_id,
                    "A pairing that conflicts at Finalize: retiring it"
                );
                self.outbox
                    .push_back(StoreJob::Retire { dev_id, session_id });
            }
            return Vec::new();
        }
        let Some(hello) = self.sessions.pending_hello(&dev_id, session_id).cloned() else {
            return Vec::new();
        };
        match self.admit(session, &dev_id, hello, config, now) {
            Ok(()) => self.sessions.commit(at, &dev_id, session_id),
            Err(None) => Vec::new(),
            Err(Some(declined)) => {
                info!(session_id, ?declined, "Client turned away (v3)");
                self.sessions.decline(at, &dev_id, session_id, declined)
            }
        }
    }

    /// Whether the session `hello` asks for may start, and what its device
    /// is told if not ([`Session::admit_v3`]).
    fn admit(
        &self,
        session: &Session,
        dev_id: &Id16,
        hello: HelloPayload,
        config: &impl ConfigSource,
        now: Instant,
    ) -> Result<(), Option<Declined>> {
        let ours = |live: &Live| self.same_slot(&live.dev_id, dev_id);
        let rights = self.creds.rights(dev_id);
        match hello.role {
            ROLE_SCREEN if rights & RIGHT_SCREEN != 0 => {
                let supersedes = self.streaming.as_ref().is_some_and(ours);
                let hello = self.permitted(dev_id, hello);
                session.admit_v3(&hello, supersedes, config, now)
            }
            ROLE_COMPANION if rights & !RIGHT_SCREEN != 0 => {
                session.open_to_v3(now)?;
                if self.companion.as_ref().is_none_or(ours) {
                    Ok(())
                } else {
                    Err(Some(declined(HelloStatus::Busy, "")))
                }
            }
            _ => Err(Some(declined(HelloStatus::Unauthorized, ""))),
        }
    }

    /// `hello` with only what its device may do on this host.
    fn permitted(&self, dev_id: &Id16, mut hello: HelloPayload) -> HelloPayload {
        if !self.creds.input_enabled {
            hello.feature_caps &= !FEATURE_WANTS_INPUT;
        }
        if !self.creds.deck_enabled {
            hello.feature_caps &= !FEATURE_DECK;
        }
        if self.creds.rights(dev_id) & RIGHT_CONTROLS == 0 {
            hello.feature_caps &= !(FEATURE_WANTS_INPUT
                | FEATURE_SCREEN_CONTROLS
                | FEATURE_DEVICE_SETTINGS
                | FEATURE_DECK);
        }
        hello
    }

    /// The device beside the screen sent an application message. Its pings
    /// are answered: they keep its session, and tell it that the host is
    /// there. Nothing else is of use to the host yet. Whether it said goodbye.
    fn hear_companion(
        &mut self,
        from: Live,
        inner_type: u8,
        body: &[u8],
        actions: &mut Actions,
    ) -> bool {
        let message = rebuild_control(inner_type, from.session_id, 0, body)
            .and_then(|datagram| eternal_wire::v2::control::parse_control(&datagram).ok());
        let ping = match message {
            Some((_, ControlMessage::Ping(ping))) => ping,
            // It goes on elsewhere, and nothing here waits for it.
            Some((_, ControlMessage::Bye(_))) => return true,
            _ => return false,
        };
        let received = crate::clock::host_now_us();
        let pong = eternal_wire::v2::control::encode_control(
            from.session_id,
            0,
            &ControlMessage::Pong(Pong {
                t1_us: ping.t1_us,
                t2_us: received,
                t3_us: crate::clock::host_now_us(),
            }),
        );
        let peer = self.sessions.live_peer(&from.dev_id).copied();
        // Sealed with the other replies of this pass.
        actions.replies.extend(peer.map(|peer| (peer, pong)));
        false
    }

    /// Whether finalizing `dev_id` would conflict, counting the Finalizes
    /// still being written: one queued for its slot makes that record the
    /// slot's active one, so only a record replacing it may follow (the
    /// first Finalize wins).
    fn would_conflict(&self, dev_id: &Id16) -> bool {
        let snapshot = &self.creds.snapshot;
        if self.queued.iter().any(|q| q.dev_id == *dev_id) {
            return false;
        }
        let slot = snapshot.slot_of(dev_id);
        match self
            .queued
            .iter()
            .rev()
            .find(|q| slot.is_some() && q.slot == slot)
        {
            Some(newer) => snapshot.replaces(dev_id) != Some(newer.dev_id),
            // A record it replaces that is being retired (a queued Remove or
            // Expire) won't be the slot's active record by the time this
            // Finalize runs.
            None => {
                snapshot.would_conflict(dev_id)
                    || snapshot
                        .replaces(dev_id)
                        .is_some_and(|old| self.creds.invalid.contains_key(&old))
            }
        }
    }

    /// Takes one hold on each record: invalid in memory until released.
    fn hold(&mut self, dev_ids: &[Id16]) {
        for dev_id in dev_ids {
            *self.creds.invalid.entry(*dev_id).or_insert(0) += 1;
        }
    }

    /// Releases one hold on each record.
    fn release(&mut self, dev_ids: &[Id16]) {
        for dev_id in dev_ids {
            if let Some(count) = self.creds.invalid.get_mut(dev_id) {
                *count -= 1;
                if *count == 0 {
                    self.creds.invalid.remove(dev_id);
                }
            }
        }
    }

    /// Ends every session for `dev_id`, with a sealed BYE to a live one,
    /// without changing what the store holds or what is invalid.
    fn end_sessions(
        &mut self,
        session: &mut Session,
        dev_id: &Id16,
        now: Instant,
        actions: &mut Actions,
    ) -> Vec<HostOutput<PeerId>> {
        if let Some(streaming) = self.streaming.filter(|s| s.dev_id == *dev_id) {
            self.streaming = None;
            actions.merge(session.end_v3(streaming.session_id, EndReason::Revoked, now));
        }
        self.sessions.revoke(self.at(now), dev_id)
    }

    /// Whether two records are the same iPad's: they share a slot.
    fn same_slot(&self, a: &Id16, b: &Id16) -> bool {
        a == b
            || self
                .creds
                .snapshot
                .slot_of(a)
                .is_some_and(|slot| self.creds.snapshot.slot_of(b) == Some(slot))
    }

    /// Step 1 of the invalidation procedure for `dev_ids`: from here they
    /// are invalid in memory, held by the job the caller queues with them,
    /// and their sessions end.
    fn invalidate(
        &mut self,
        session: &mut Session,
        dev_ids: &[Id16],
        now: Instant,
        actions: &mut Actions,
    ) -> Vec<HostOutput<PeerId>> {
        self.hold(dev_ids);
        let mut out = Vec::new();
        for dev_id in dev_ids {
            out.extend(self.end_sessions(session, dev_id, now, actions));
        }
        out
    }

    /// Remove, by the host user: ends the records' sessions now, then the
    /// store retires them.
    pub fn remove(
        &mut self,
        session: &mut Session,
        dev_ids: &[Id16],
        config: &impl ConfigSource,
        now: Instant,
    ) -> Actions {
        let mut actions = Actions::default();
        let out = self.invalidate(session, dev_ids, now, &mut actions);
        self.outbox.push_back(StoreJob::Remove {
            dev_ids: dev_ids.to_vec(),
        });
        self.apply(session, out, config, now, &mut actions);
        actions
    }

    /// A store job finished.
    pub fn job_done(
        &mut self,
        session: &mut Session,
        done: JobDone,
        config: &impl ConfigSource,
        now: Instant,
    ) -> Actions {
        let mut actions = Actions::default();
        let at = self.at(now);
        // A closed store stays closed: an older answer read after the close
        // brings back no key, and acks or refuses nothing.
        self.store_closed |= done.closed;
        self.creds.snapshot = if self.store_closed {
            Arc::default()
        } else {
            done.snapshot
        };
        // What the store now holds supersedes what this job held in memory.
        let snapshot = &self.creds.snapshot;
        self.creds
            .timestamps
            .retain(|dev_id, ts| snapshot.last_committed_timestamp(dev_id) < *ts);
        self.release(done.job.holds());
        if let StoreJob::Commit {
            dev_id,
            finalize: true,
            ..
        } = &done.job
        {
            if let Some(i) = self.queued.iter().position(|q| q.dev_id == *dev_id) {
                self.queued.remove(i);
            }
        }
        let mut out = Vec::new();
        if self.store_closed {
            // The store is gone: no pairing can be used, and nothing more
            // commits until the host restarts.
            if self.pairings == Pairings::Ready {
                warn!("The credential store closed: v3 pairings are unavailable");
                self.pairings =
                    Pairings::Unavailable("the credential store could not reopen".into());
            }
            self.queued.clear();
            // No QR stays open, and a pairing in flight ends unanswered: it's
            // unknown whether its write landed.
            self.end_invitations();
            for live in [self.streaming, self.companion].into_iter().flatten() {
                out.extend(self.end_sessions(session, &live.dev_id, now, &mut actions));
            }
            self.apply(session, out, config, now, &mut actions);
            return actions;
        }
        match (done.job, done.result) {
            (
                StoreJob::Commit {
                    dev_id, session_id, ..
                },
                Ok(None | Some(Finalize::AlreadyActive | Finalize::Promoted { .. })),
            ) => out.extend(self.sessions.ack(at, &dev_id, session_id, &self.creds)),
            (StoreJob::Commit { dev_id, .. }, result) => {
                // Not durable, or it conflicted after all: the session
                // never gets its ack and ends now.
                match result {
                    Ok(_) => {
                        warn!("A committed pairing conflicted at Finalize: ending its session")
                    }
                    Err(error) => warn!(%error, "Could not store a committed session: ending it"),
                }
                out.extend(self.end_sessions(session, &dev_id, now, &mut actions));
            }
            (
                StoreJob::Retire {
                    dev_id, session_id, ..
                },
                result,
            ) => {
                if let Err(error) = &result {
                    warn!(%error, "Could not retire a conflicting pairing");
                }
                if matches!(result, Ok(Some(Finalize::Conflict))) {
                    out.extend(self.sessions.refuse(at, &dev_id, session_id, &self.creds));
                }
            }
            (StoreJob::Remove { .. }, Err(error)) => {
                // The reopen settled it: the snapshot says whether it's gone.
                warn!(%error, "A pairing's removal failed; the store reopened to settle it");
            }
            (StoreJob::Expire { .. }, result) => {
                self.expiring = false;
                if let Err(error) = result {
                    warn!(%error, "Could not expire old pending pairings");
                }
            }
            (StoreJob::Remove { .. }, Ok(_)) => {}
            (StoreJob::AddPending { dev_id, .. }, result) => {
                self.adding.retain(|adding| *adding != dev_id);
                // The store's state after the job (and any reopen) decides:
                // a write that failed after it reached the disk is stored,
                // and a retry of it would only find a duplicate.
                let landed = self.creds.snapshot.key(&dev_id).is_some();
                let result = match result {
                    Ok(_) => StoreResult::Stored,
                    _ if landed => StoreResult::Stored,
                    Err(StoreError::TooMany) => StoreResult::TooMany,
                    Err(error) => {
                        warn!(%error, "Could not store a new pairing; the iPad's next confirm tries again");
                        StoreResult::Failed
                    }
                };
                // Only one of them has a pairing of that id.
                let answered = [
                    (Way::Qr, &mut self.pairing),
                    (Way::Qr, &mut self.pairing_before),
                    (Way::Code, &mut self.codes.pairing),
                ]
                .into_iter()
                .chain(self.offers.iter_mut().map(|offer| {
                    let way = Way::Token(offer.device.0);
                    (way, &mut offer.pairing)
                }))
                .chain(self.cable_offers.iter_mut().map(|offer| {
                    let way = Way::Cable(offer.device.0);
                    (way, &mut offer.pairing)
                }))
                .find_map(|(way, pairing)| {
                    let answers = pairing.stored(at, &dev_id, result, &self.creds);
                    (!answers.is_empty()).then_some((way, answers))
                });
                if let Some((way, answers)) = answered {
                    if matches!(answers.last(), Some(PairOutput::Paired { .. })) {
                        session.someone_paired();
                        self.used(way, &dev_id, config, now);
                    }
                    self.apply_pairing(answers, config, now, &mut actions);
                }
            }
        }
        self.apply(session, out, config, now, &mut actions);
        actions
    }

    /// Runs the timers: the session table's, and the expiry of old pending
    /// records. Call it on every transport tick.
    pub fn tick(
        &mut self,
        session: &mut Session,
        config: &impl ConfigSource,
        now: Instant,
    ) -> Actions {
        let mut actions = Actions::default();
        let at = self.at(now);
        let mut out = self.sessions.poll(at);
        self.pairing.poll(at);
        self.pairing_before.poll(at);
        let offers = self.offers.iter_mut().chain(&mut self.cable_offers);
        offers.for_each(|offer| offer.pairing.poll(at));
        self.codes.poll(at);
        if now >= self.next_expire_check && !self.expiring {
            self.next_expire_check = now + EXPIRE_CHECK;
            let now_s = self.wall_s(now);
            if session.connections() == Connections::Both {
                let paired = !self.creds.snapshot.is_empty();
                let closes = config.pairing().is_some_and(|pairing| {
                    let mut pairing = pairing.lock();
                    let closes = pairing.ipads.close_in_time(paired, now_s).is_some();
                    if closes {
                        // None of them may use it any more.
                        pairing.ask_everyone();
                        if let Err(error) = pairing.renew_token() {
                            warn!(%error, "Could not renew the pairing token");
                        }
                    }
                    closes
                });
                if closes {
                    session.set_connections(Connections::V3);
                    self.close_offers();
                }
            }
            // A record whose Finalize is being written is active once it
            // lands (the writer runs jobs in order), so it doesn't expire.
            let expiring: Vec<Id16> = self
                .creds
                .snapshot
                .expiring(now_s)
                .into_iter()
                .filter(|dev_id| !self.queued.iter().any(|q| q.dev_id == *dev_id))
                .collect();
            if !expiring.is_empty() && self.pairings == Pairings::Ready {
                self.expiring = true;
                out.extend(self.invalidate(session, &expiring, now, &mut actions));
                self.outbox.push_back(StoreJob::Expire {
                    now_s,
                    dev_ids: expiring,
                });
            }
        }
        self.apply(session, out, config, now, &mut actions);
        actions
    }

    /// Seals what [`Session`] decided to send a v3 session: its control
    /// replies, and its goodbye, which becomes the session table's BYE. A v2
    /// session's go out as they are. Call it on every [`Actions`] that
    /// [`Session`] produced outside this module (its own ticks).
    pub fn seal(&mut self, session: &Session, now: Instant, actions: &mut Actions) {
        let at = self.at(now);
        actions.replies = std::mem::take(&mut actions.replies)
            .into_iter()
            .filter_map(|(to, datagram)| self.seal_reply(at, to, datagram))
            .collect();
        actions.goodbye = actions
            .goodbye
            .take()
            .and_then(|goodbye| self.seal_goodbye(at, goodbye));
        // A packet can arrive after Session::shut_down or disconnect, before
        // the next tick or the departing transport takes the goodbye. Keep
        // the session until it seals the reason and any change of mode.
        // Only an end without a goodbye needs our liveness fallback.
        if let Some(streaming) = self.streaming {
            if session.v3_session_id() != Some(streaming.session_id) && !session.goodbye_pending() {
                self.streaming = None;
                for output in self
                    .sessions
                    .end(at, &streaming.dev_id, CloseReason::Liveness)
                {
                    if let HostOutput::Send { to, datagram } = output {
                        actions.replies.push((to, datagram));
                    }
                }
            }
        }
    }

    /// One control datagram [`Session`] made, sealed if it is for a v3
    /// session; `None` when that is over.
    fn seal_reply(
        &mut self,
        at: Duration,
        to: PeerId,
        datagram: Vec<u8>,
    ) -> Option<(PeerId, Vec<u8>)> {
        match split_control(&datagram) {
            Some((packet_type, session_id, body)) if session_id & SESSION_ID_FLAG != 0 => {
                let live = self.live(session_id)?;
                self.sessions.seal(at, &live.dev_id, packet_type, body)
            }
            // A v2 session's, a refused HELLO2, or a record sealed before.
            _ => Some((to, datagram)),
        }
    }

    /// Only the authenticated viewer may keep a desktop grant across two
    /// handshakes. The device name and ID in a HELLO are client preferences.
    #[cfg(target_os = "linux")]
    pub(crate) fn screen_owner(&self, session_id: u32) -> Option<Id16> {
        self.streaming
            .filter(|live| live.session_id == session_id)
            .map(|live| live.dev_id)
    }

    /// The one place that says whether a session may carry the camera: a live
    /// one, of a device that has the right to it. Its number for the camera's
    /// service stays the same when the device begins a new session.
    pub fn camera_device(&self, session_id: u32) -> Option<Device> {
        let dev_id = self.live(session_id)?.dev_id;
        // Random, so half of it is as good.
        (self.creds.rights(&dev_id) & RIGHT_CAMERA != 0)
            .then_some(u128::from_le_bytes(dev_id) as Device)
    }

    /// The live session with this id.
    fn live(&self, session_id: u32) -> Option<Live> {
        [self.streaming, self.companion]
            .into_iter()
            .flatten()
            .find(|live| live.session_id == session_id)
    }

    /// A v2 datagram for a live session, sealed ([`seal`]).
    fn seal_datagram(&mut self, now: Instant, datagram: &[u8]) -> Option<Vec<u8>> {
        let session_id = u32::from_le_bytes(datagram.get(8..12)?.try_into().ok()?);
        let live = self.live(session_id)?;
        let packet_type = datagram[3];
        let [head, rest] =
            if packet_type == PacketType::Media as u8 || packet_type == PacketType::Audio as u8 {
                media_body(datagram)
            } else {
                [&[], datagram.get(CONTROL_HEADER_SIZE..)?]
            };
        let mut record = Vec::with_capacity(RECORD_OVERHEAD + head.len() + rest.len());
        self.sessions.seal_into(
            self.at(now),
            &live.dev_id,
            packet_type,
            &[head, rest],
            &mut record,
        )?;
        Some(record)
    }

    fn is_nack(&self, datagram: &[u8]) -> bool {
        self.streaming.is_some_and(|streaming| {
            self.sessions.peek(&streaming.dev_id, datagram) == Some(PacketType::Nack as u8)
        })
    }

    /// See [`is_from_companion`].
    fn is_from_companion(&self, source: PeerId, datagram: &[u8]) -> bool {
        self.companion.is_some_and(|companion| {
            datagram.get(8..12) == Some(companion.session_id.to_le_bytes().as_slice())
                && self
                    .sessions
                    .live_peer(&companion.dev_id)
                    .is_some_and(|peer| peer.same_endpoint(source))
        })
    }

    /// The goodbye [`Session`] left for `old`, the screen session a commit
    /// replaces before any tick sealed it, sealed now with its own reason.
    /// `None`, and nothing taken, when the goodbye waiting is another's.
    fn seal_waiting_goodbye(
        &mut self,
        session: &mut Session,
        old: Live,
        at: Duration,
    ) -> Option<Goodbye> {
        let (_, session_id, _) = split_control(&session.pending_goodbye()?.bye)?;
        if session_id != old.session_id {
            return None;
        }
        let goodbye = session.take_goodbye()?;
        let replacing = self.streaming.replace(old);
        let sealed = self.seal_goodbye(at, goodbye);
        self.streaming = replacing;
        sealed
    }

    /// [`Session`]'s goodbye: a v3 session's ends it in the session table.
    fn seal_goodbye(&mut self, at: Duration, goodbye: Goodbye) -> Option<Goodbye> {
        let Some((_, session_id, _)) = split_control(&goodbye.bye) else {
            // Sealed already, for a session a commit replaced
            // ([`Self::seal_waiting_goodbye`]).
            let sealed = goodbye.bye.get(3) == Some(&eternal_wire::v3::SEALED_TYPE);
            return sealed.then_some(goodbye);
        };
        if session_id & SESSION_ID_FLAG == 0 {
            return Some(goodbye);
        }
        let Ok((_, ControlMessage::Bye(bye))) =
            eternal_wire::v2::control::parse_control(&goodbye.bye)
        else {
            return None;
        };
        let state = goodbye
            .state
            .and_then(|state| self.seal_reply(at, goodbye.peer, state));
        let streaming = self.streaming.take_if(|s| s.session_id == session_id)?;
        self.sessions
            .end(at, &streaming.dev_id, CloseReason::Host(bye))
            .into_iter()
            .find_map(|output| match output {
                // Sent like v2's goodbye, a few copies apart.
                HostOutput::Send { to, datagram } => Some(Goodbye {
                    peer: to,
                    state: state.clone().map(|(_, state)| state),
                    bye: datagram,
                }),
                _ => None,
            })
    }
}

/// Whether this is a v2 datagram that names a v3 session. The host makes
/// them; none leaves it unsealed ([`seal`]).
fn names_v3(datagram: &[u8]) -> bool {
    datagram.len() >= 12
        && datagram[3] < eternal_wire::v3::SEALED_TYPE
        && datagram[11] & (SESSION_ID_FLAG >> 24) as u8 != 0
}

/// A v2 control datagram's type, `session_id` and body.
fn split_control(datagram: &[u8]) -> Option<(u8, u32, &[u8])> {
    if datagram.len() < CONTROL_HEADER_SIZE {
        return None;
    }
    let prefix = CommonPrefix::decode(datagram).ok()?;
    if prefix.packet_type as u8 >= eternal_wire::v3::SEALED_TYPE {
        return None;
    }
    let session_id = u32::from_le_bytes(datagram[8..12].try_into().ok()?);
    Some((
        prefix.packet_type as u8,
        session_id,
        &datagram[CONTROL_HEADER_SIZE..],
    ))
}

/// The v2 control datagram a record carries: its inner type and body, under
/// the session's id, with the record counter as `msg_seq` (counters stay
/// below 2^32). `None` for a type that isn't a v2 control message.
fn rebuild_control(inner_type: u8, session_id: u32, counter: u64, body: &[u8]) -> Option<Vec<u8>> {
    let packet_type = PacketType::from_u8(inner_type)?;
    if matches!(
        packet_type,
        PacketType::Media | PacketType::MediaFec | PacketType::Audio | PacketType::Error
    ) {
        return None;
    }
    let payload_len = u16::try_from(body.len()).ok()?;
    let msg_seq = u32::try_from(counter).ok()?;
    let mut datagram = vec![0u8; CONTROL_HEADER_SIZE + body.len()];
    CommonPrefix {
        packet_type,
        flags: 0,
        payload_len,
    }
    .encode_into(&mut datagram);
    datagram[8..12].copy_from_slice(&session_id.to_le_bytes());
    datagram[12..16].copy_from_slice(&msg_seq.to_le_bytes());
    datagram[CONTROL_HEADER_SIZE..].copy_from_slice(body);
    Some(datagram)
}

/// The store's one writer: a thread that runs jobs in order and reopens
/// the store after a failure that needs it.
pub struct Writer {
    jobs: std::sync::mpsc::Sender<StoreJob>,
    done: std::sync::mpsc::Receiver<JobDone>,
    notify: Arc<tokio::sync::Notify>,
}

impl Writer {
    pub fn spawn<D, K>(
        store: eternal_credstore::CredentialStore<D, K>,
        rng: impl FnMut() -> Box<dyn Random + Send> + Send + 'static,
    ) -> std::io::Result<Self>
    where
        D: eternal_credstore::Disk + Send + 'static,
        K: eternal_credstore::Keyring + Send + 'static,
    {
        let (jobs, job_rx) = std::sync::mpsc::channel::<StoreJob>();
        let (done_tx, done) = std::sync::mpsc::channel();
        let notify = Arc::new(tokio::sync::Notify::new());
        let woken = Arc::clone(&notify);
        std::thread::Builder::new()
            .name("credential-store".into())
            .spawn(move || {
                let mut rng = rng;
                let mut store = Some(store);
                for job in job_rx {
                    let done = run_and_settle(&mut store, job, &mut rng);
                    if done_tx.send(done).is_err() {
                        break;
                    }
                    woken.notify_one();
                }
            })?;
        Ok(Self { jobs, done, notify })
    }
}

/// A message about the camera ([`eternal_wire::camera::wire`]) that waits for
/// the transport: its session, type and body.
type CameraMessage = (u32, u8, Vec<u8>);

/// How many of them wait for the transport. Any may get lost.
const CAMERA_WAITING: usize = 64;

/// v3 on this host: the session table and its store's writer. Lives in
/// `SharedControl::v3` across pipeline restarts, as [`Session`] does.
pub struct V3Runtime {
    pub host: V3Host,
    writer: Option<Writer>,
    /// Remove requests from outside the transport, taken on its next tick.
    removes: Vec<Vec<Id16>>,
    /// The jobs the writer has, oldest first: their results come back in
    /// this order.
    sent: VecDeque<StoreJob>,
    /// Results for jobs no writer will run (it's gone, or there never was
    /// one): each comes back closed, as from a store that can't reopen.
    dead: Vec<JobDone>,
    /// What the camera's service says to its device, until the transport
    /// wakes and seals it.
    camera: (
        std::sync::mpsc::SyncSender<CameraMessage>,
        std::sync::mpsc::Receiver<CameraMessage>,
    ),
}

/// The result of a job no store ran: the store is closed.
fn closed(job: StoreJob) -> JobDone {
    JobDone {
        job,
        result: Err(StoreError::NeedsReopen),
        snapshot: Arc::default(),
        closed: true,
    }
}

impl V3Runtime {
    pub fn new(host: V3Host, writer: Option<Writer>) -> Self {
        Self {
            host,
            writer,
            removes: Vec::new(),
            sent: VecDeque::new(),
            dead: Vec::new(),
            camera: std::sync::mpsc::sync_channel(CAMERA_WAITING),
        }
    }

    /// Jobs the writer has, or finished, that the transport hasn't taken
    /// back yet. Simulations wait for 0 before moving their clock.
    pub fn jobs_in_flight(&self) -> usize {
        self.sent.len() + self.dead.len()
    }

    /// The device of this session and the way the camera's messages take there,
    /// or `None` if it may not carry them.
    pub fn camera_way(&self, session_id: u32) -> Option<(Device, crate::camera::SendTo)> {
        let wake = self.notify()?;
        let waiting = self.camera.0.clone();
        let device = self.host.camera_device(session_id)?;
        let send = move |kind, body: &[u8]| {
            if waiting.try_send((session_id, kind, body.to_vec())).is_ok() {
                wake.notify_one();
            }
        };
        Some((device, Box::new(send)))
    }

    /// Seals what waits for a device that may still have it.
    fn seal_camera(&mut self, now: Instant, actions: &mut Actions) {
        let at = self.host.at(now);
        for (session_id, kind, body) in self.camera.1.try_iter() {
            if self.host.camera_device(session_id).is_none() {
                continue;
            }
            let sealed = self
                .host
                .live(session_id)
                .and_then(|live| self.host.sessions.seal(at, &live.dev_id, kind, &body));
            actions.replies.extend(sealed);
        }
    }

    /// Wakes the transport when a job finished, or the camera has something
    /// to say.
    pub fn notify(&self) -> Option<Arc<tokio::sync::Notify>> {
        self.writer.as_ref().map(|w| Arc::clone(&w.notify))
    }

    /// Asks the transport to remove these records on its next tick.
    pub fn request_remove(&mut self, dev_ids: Vec<Id16>) {
        self.removes.push(dev_ids);
    }

    fn flush(&mut self) {
        let jobs = self.host.take_jobs();
        for job in jobs {
            match &self.writer {
                Some(writer) if writer.jobs.send(job.clone()).is_ok() => self.sent.push_back(job),
                writer => {
                    warn!("The credential store's writer is gone: this job can't run");
                    self.dead.push(closed(job));
                    if let Some(writer) = writer {
                        writer.notify.notify_one();
                    }
                }
            }
        }
    }

    /// Every result that's in: the writer's, in order, and a closed one
    /// for each job a writer that's gone never answered.
    fn take_done(&mut self) -> Vec<JobDone> {
        let mut done = Vec::new();
        if let Some(writer) = &self.writer {
            loop {
                match writer.done.try_recv() {
                    Ok(result) => {
                        self.sent.pop_front();
                        done.push(result);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        done.extend(self.sent.drain(..).map(closed));
                        break;
                    }
                }
            }
        }
        done.append(&mut self.dead);
        done
    }
}

/// Feeds one datagram to the v3 host. `None` with v3 off, or when the
/// datagram is [`handle_v2`]'s.
pub fn on_datagram(
    shared: &crate::control::SharedControl,
    source: PeerId,
    datagram: &[u8],
    config: &impl ConfigSource,
    now: Instant,
) -> Option<Actions> {
    let mut v3 = shared.v3.lock();
    let runtime = v3.as_mut()?;
    let actions = {
        let mut session = shared.session.lock();
        runtime
            .host
            .handle_datagram(&mut session, source, datagram, config, now)
    };
    runtime.flush();
    let from_camera = std::mem::take(&mut runtime.host.from_camera);
    #[cfg(any(windows, target_os = "linux"))]
    let from_mic = std::mem::take(&mut runtime.host.from_mic);
    drop(v3);
    #[cfg(any(windows, target_os = "linux"))]
    for (session_id, counter, kind, body) in from_mic {
        shared.microphone.hear(session_id, counter, kind, &body);
    }
    if let Some(camera) = shared.camera.get() {
        for (device, kind, body) in from_camera {
            camera.heard(device, kind, &body);
        }
    }
    actions
}

/// A v2 iPad's message, for [`Session`]. What it does to a v3 session (a
/// silent one gives way to another iPad) is said sealed.
pub fn handle_v2(
    shared: &crate::control::SharedControl,
    source: PeerId,
    header: &ControlHeader,
    message: ControlMessage,
    datagram_len: usize,
    config: &impl ConfigSource,
    now: Instant,
) -> Actions {
    let mut v3 = shared.v3.lock();
    let mut session = shared.session.lock();
    let mut actions = session.handle_datagram(source, header, message, datagram_len, config, now);
    if let Some(runtime) = v3.as_mut() {
        runtime.host.seal(&session, now, &mut actions);
        // Whichever key of a QR code is used first ends the other.
        if config.pairing().is_some_and(|p| p.lock().take_qr_used()) {
            runtime.host.close_pairing();
        }
        // No code helps while nothing can pair.
        if session.connections() == Connections::V3 && runtime.host.pairings != Pairings::Ready {
            session.dismiss_asking(now);
        }
    }
    actions
}

/// The session's tick. In v3 mode its sends are sealed, the session table's
/// timers run, and any requested Remove starts.
pub fn tick(
    shared: &crate::control::SharedControl,
    config: &impl ConfigSource,
    send_heartbeat: bool,
    now: Instant,
) -> Actions {
    tick_with(shared, config, now, |session| {
        session.tick(config, send_heartbeat, now)
    })
}

/// [`tick`] while the stream restarts ([`Session::restart_tick`]).
pub fn restart_tick(
    shared: &crate::control::SharedControl,
    config: &impl ConfigSource,
    now: Instant,
) -> Actions {
    tick_with(shared, config, now, |session| {
        session.restart_tick(config, now)
    })
}

fn tick_with(
    shared: &crate::control::SharedControl,
    config: &impl ConfigSource,
    now: Instant,
    tick: impl FnOnce(&mut Session) -> Actions,
) -> Actions {
    let mut v3 = shared.v3.lock();
    let mut session = shared.session.lock();
    let mut actions = tick(&mut session);
    let Some(runtime) = v3.as_mut() else {
        return actions;
    };
    runtime.host.seal(&session, now, &mut actions);
    actions.merge(runtime.host.tick(&mut session, config, now));
    for dev_ids in std::mem::take(&mut runtime.removes) {
        actions.merge(runtime.host.remove(&mut session, &dev_ids, config, now));
    }
    runtime.flush();
    // Every result that's in, in order: the writer's answers, then its
    // unanswered jobs as closed if it's gone (a panic wakes nobody), then
    // jobs no writer took. The store-done wake may not have run yet.
    for done in runtime.take_done() {
        actions.merge(runtime.host.job_done(&mut session, done, config, now));
    }
    drop(session);
    runtime.flush();
    actions
}

/// Feeds every finished store job back and says what the camera has to say, in
/// v3 mode.
pub fn on_jobs_done(
    shared: &crate::control::SharedControl,
    config: &impl ConfigSource,
    now: Instant,
) -> Option<Actions> {
    let mut v3 = shared.v3.lock();
    let runtime = v3.as_mut()?;
    let done = runtime.take_done();
    let mut actions = Actions::default();
    let mut session = shared.session.lock();
    for done in done {
        actions.merge(runtime.host.job_done(&mut session, done, config, now));
    }
    drop(session);
    runtime.flush();
    runtime.seal_camera(now, &mut actions);
    Some(actions)
}

/// Opens the pairing window for a QR that points at `addr`, in v3 mode.
pub fn open_pairing(
    shared: &crate::control::SharedControl,
    addr: std::net::SocketAddr,
    host_name: &str,
) -> Option<Result<QrPayload, PairingClosed>> {
    let mut v3 = shared.v3.lock();
    let runtime = v3.as_mut()?;
    Some(runtime.host.open_pairing(Instant::now(), addr, host_name))
}

/// What the PC's QR code says for `address` in v3 mode ([`V3Host::qr_link`]).
/// `None` with v3 off, and while it can't take another iPad.
pub fn qr_link(
    shared: &crate::control::SharedControl,
    address: &str,
    v2_token: Option<Id16>,
) -> Option<Zeroizing<String>> {
    let mut v3 = shared.v3.lock();
    let host = &mut v3.as_mut()?.host;
    let takes_v2 = shared.session.lock().connections() == Connections::Both;
    let v2_token = v2_token.filter(|_| takes_v2);
    let name = crate::discovery::hostname().unwrap_or_else(|| "EternalMonitor".to_string());
    host.qr_link(Instant::now(), address.parse().ok()?, &name, v2_token)
        .ok()
}

/// A device on the PC's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paired {
    pub slot: Id16,
    pub name: String,
    pub connected: bool,
}

/// Why there is no list of paired devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoList {
    /// It can't be read. [`start_over`] helps.
    Unreadable,
    /// Only a signed copy can keep one ([`Pairings::Unsigned`]).
    Unsigned,
}

/// The devices paired with this PC, in v3 mode, or why they can't be read.
pub fn paired(shared: &crate::control::SharedControl) -> Option<Result<Vec<Paired>, NoList>> {
    let v3 = shared.v3.lock();
    let host = &v3.as_ref()?.host;
    match host.pairings {
        Pairings::Ready => {}
        Pairings::Unavailable(_) => return Some(Err(NoList::Unreadable)),
        Pairings::Unsigned => return Some(Err(NoList::Unsigned)),
    }
    let snapshot = &host.creds.snapshot;
    let live = [host.streaming, host.companion].map(|live| snapshot.slot_of(&live?.dev_id));
    let devices = snapshot.devices().into_iter();
    // One being removed is off the list at once.
    let devices = devices.filter(|d| !d.dev_ids.iter().all(|id| host.creds.key(id).is_none()));
    Some(Ok(devices
        .map(|device| Paired {
            slot: device.slot_id,
            connected: live.contains(&Some(device.slot_id)),
            name: device.name,
        })
        .collect()))
}

/// Removes the device in `slot`, or, with `None`, every device: its session
/// ends, and it pairs again before the next. The token that iPads without v3
/// share, the code, and every open invitation end with it, so nothing from
/// before pairs it or anyone else. Those iPads type the code once more
/// ([`crate::ipads::Ipads::not_moved`]).
pub fn remove(
    shared: &crate::control::SharedControl,
    slot: Option<&Id16>,
) -> Result<(), getrandom::Error> {
    // Held throughout: no pairing starts in between.
    let mut v3 = shared.v3.lock();
    if let Some(runtime) = v3.as_mut() {
        let devices = runtime.host.creds.snapshot.devices().into_iter();
        let removed = devices.filter(|d| slot.is_none_or(|slot| d.slot_id == *slot));
        let mut dev_ids: Vec<Id16> = removed.flat_map(|d| d.dev_ids).collect();
        dev_ids.extend(runtime.host.end_invitations());
        if !dev_ids.is_empty() {
            runtime.request_remove(dev_ids);
        }
    }
    let mut pairing = shared.pairing.lock();
    if slot.is_none() {
        pairing.ipads.forget();
    }
    pairing.removed(slot)
}

/// Removes the devices that connect without v3: the one that is connected
/// leaves, and each types the code once more.
pub fn remove_older(shared: &crate::control::SharedControl) -> Result<(), getrandom::Error> {
    let mut v3 = shared.v3.lock();
    let host = v3.as_mut().map(|runtime| &mut runtime.host);
    host.into_iter().for_each(V3Host::close_offers);
    shared.pairing.lock().regenerate_token()?;
    drop(v3);
    let older = {
        let session = shared.session.lock();
        session.is_active() && session.v3_session_id().is_none()
    };
    if older {
        shared.disconnect_ipad();
    }
    Ok(())
}

/// Whether iPads without v3 connect too; `None` with v3 off, and on a Mac,
/// which never took them.
pub fn takes_older(shared: &crate::control::SharedControl) -> Option<bool> {
    let on = shared.v3.lock().is_some() && !cfg!(target_os = "macos") && !shared.linux_desktop();
    on.then(|| shared.session.lock().connections() == Connections::Both)
}

/// The switch for them in Settings. One that is connected stays so.
pub fn take_older(shared: &crate::control::SharedControl, takes: bool) {
    if shared.linux_desktop() {
        return;
    }
    let connections = if takes {
        Connections::Both
    } else {
        Connections::V3
    };
    let mut v3 = shared.v3.lock();
    shared.session.lock().set_connections(connections);
    let mut pairing = shared.pairing.lock();
    pairing.ipads.take_older(takes, crate::ipads::now_s());
    if !takes {
        if let Some(runtime) = v3.as_mut() {
            runtime.host.close_offers();
        }
        pairing.ask_everyone();
        if let Err(error) = pairing.renew_token() {
            warn!(%error, "Could not renew the pairing token");
        }
    }
}

/// How a datagram leaves ([`seal`]).
pub enum Seal {
    /// As it is: it names no v3 session.
    Clear,
    Sealed(Vec<u8>),
    /// Not at all: the v3 session it names is over.
    Over,
}

/// Seals a v2 datagram that names a v3 session. Every datagram the transport
/// sends passes here on its way out.
pub fn seal(v3: &parking_lot::Mutex<Option<V3Runtime>>, datagram: &[u8], now: Instant) -> Seal {
    if !names_v3(datagram) {
        return Seal::Clear;
    }
    let mut v3 = v3.lock();
    v3.as_mut()
        .and_then(|runtime| runtime.host.seal_datagram(now, datagram))
        .map_or(Seal::Over, Seal::Sealed)
}

/// How much larger a media or audio datagram of this session is once it has
/// left.
pub fn media_extra(session_id: u32) -> usize {
    if session_id & SESSION_ID_FLAG == 0 {
        0
    } else {
        SEALED_MEDIA_EXTRA
    }
}

/// Whether this is a sealed request for lost packets from the iPad the host
/// streams to. It stays to be handled.
pub fn is_nack(shared: &crate::control::SharedControl, datagram: &[u8]) -> bool {
    use eternal_wire::v3::wire::{classify, V3Kind};
    classify(datagram) == V3Kind::Sealed
        && shared
            .v3
            .lock()
            .as_ref()
            .is_some_and(|runtime| runtime.host.is_nack(datagram))
}

/// Whether a sealed datagram from `source` is the device's beside the screen,
/// as [`Session::is_from_client`] tells the other's. Doesn't open it.
pub fn is_from_companion(
    shared: &crate::control::SharedControl,
    source: PeerId,
    datagram: &[u8],
) -> bool {
    use eternal_wire::v3::wire::{classify, V3Kind};
    classify(datagram) == V3Kind::Sealed
        && shared
            .v3
            .lock()
            .as_ref()
            .is_some_and(|runtime| runtime.host.is_from_companion(source, datagram))
}

/// The goodbye an update left for a stopped stream, sealed in v3 mode.
pub fn take_goodbye(shared: &crate::control::SharedControl, now: Instant) -> Option<Goodbye> {
    // As in tick_with, take and seal under the same locks. No other
    // packet can see an empty queue before the goodbye is sealed.
    let mut v3 = shared.v3.lock();
    let mut session = shared.session.lock();
    let goodbye = session.take_goodbye();
    let Some(runtime) = v3.as_mut() else {
        return goodbye;
    };
    let mut actions = Actions {
        goodbye,
        ..Actions::default()
    };
    runtime.host.seal(&session, now, &mut actions);
    // A session that ended without a goodbye of its own gets one as a reply.
    actions.goodbye.or_else(|| {
        let (peer, bye) = actions.replies.pop()?;
        Some(Goodbye {
            peer,
            state: None,
            bye,
        })
    })
}

/// A throwaway keyring must never be used to open a real pairing database.
/// Recovery treats records without their matching keyring as discarded.
#[cfg(feature = "test-hooks")]
pub(crate) fn temporary_pairings() -> bool {
    std::env::var_os("ETERNAL_KEYRING_IN_MEMORY").is_some()
}

/// Where the store and the host id live: `credentials` in
/// `%LOCALAPPDATA%\EternalMonitor` (local, never roaming), on a Mac beside
/// the settings.
pub fn store_dir() -> Option<std::path::PathBuf> {
    #[cfg(feature = "test-hooks")]
    if temporary_pairings() {
        return None;
    }
    let app = if cfg!(windows) {
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join(crate::build_identity::NAME)
    } else {
        crate::settings::app_data_dir()?
    };
    Some(app.join("credentials"))
}

/// This host's `host_id`, made once per install and kept in `dir`.
pub fn host_id(dir: &std::path::Path, rng: &mut dyn Random) -> std::io::Result<Id16> {
    let path = dir.join("host-id");
    match std::fs::read(&path) {
        Ok(bytes) if bytes.len() == 16 => {
            let mut id = [0u8; 16];
            id.copy_from_slice(&bytes);
            return Ok(id);
        }
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "host-id is damaged",
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut id = [0u8; 16];
    rng.fill(&mut id);
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join("host-id.tmp");
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(&id)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    Ok(id)
}

/// Turns v3 on with this store: from here v3 iPads connect with the records
/// it holds. A v2 iPad still connects as before, except to a Mac, which has
/// taken only v3 from the start. A store that can't open leaves the host's
/// pairings unavailable; nothing on disk or in the keyring is changed.
pub fn enable_with<D, K>(
    shared: &crate::control::SharedControl,
    host_id: Id16,
    disk: D,
    keyring: K,
    mut rng: impl FnMut() -> Box<dyn Random + Send> + Send + 'static,
) where
    D: eternal_credstore::Disk + Send + 'static,
    K: eternal_credstore::Keyring + Send + 'static,
{
    let (snapshot, pairings, writer) =
        match eternal_credstore::CredentialStore::open(disk, keyring, rng()) {
            Ok((store, report)) => {
                if !report.recovery.is_empty() || !report.discarded.is_empty() {
                    info!(recovery = ?report.recovery, discarded = report.discarded.len(),
                        "Credential store recovered at open");
                }
                let snapshot = store.snapshot();
                match Writer::spawn(store, rng) {
                    Ok(writer) => (Some(snapshot), Pairings::Ready, Some(writer)),
                    Err(error) => (None, Pairings::Unavailable(error.to_string()), None),
                }
            }
            Err(eternal_credstore::StoreError::Io(error))
                if error.kind() == std::io::ErrorKind::Unsupported =>
            {
                (None, Pairings::Unsigned, None)
            }
            Err(error) => (None, Pairings::Unavailable(error.to_string()), None),
        };
    turn_on(shared, host_id, snapshot, pairings, writer);
}

fn turn_on(
    shared: &crate::control::SharedControl,
    host_id: Id16,
    snapshot: Option<Arc<CredentialSnapshot>>,
    pairings: Pairings,
    writer: Option<Writer>,
) {
    match &pairings {
        Pairings::Ready => info!("v3 transport on: iPads connect with their v3 pairings"),
        Pairings::Unavailable(reason) => {
            warn!(%reason, "v3 pairings unavailable: nothing was changed; no iPad can connect with one until the store opens")
        }
        Pairings::Unsigned => {
            warn!("v3 pairings unavailable: this copy isn't signed to use the Keychain")
        }
    }
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut host = V3Host::new(
        host_id,
        snapshot,
        pairings,
        Box::new(eternal_wire::v3::SystemRandom::default()),
        Instant::now(),
        wall_us(),
    );
    #[cfg(target_os = "linux")]
    if let Some(linux) = &shared.linux {
        host.creds.linux_access(linux);
    }
    let older = {
        let mut pairing = shared.pairing.lock();
        pairing.turn_private();
        shared.computer.seals();
        let paired = !host.creds.snapshot.is_empty();
        let paired = (paired || host.pairings == Pairings::Ready).then_some(paired);
        pairing.ipads.keys_opened(paired);
        let older =
            !cfg!(target_os = "macos") && !shared.linux_desktop() && pairing.ipads.takes_older();
        if !older {
            pairing.ask_everyone();
        }
        older
    };
    let connections = if older {
        Connections::Both
    } else {
        Connections::V3
    };
    shared.session.lock().set_connections(connections);
    *shared.v3.lock() = Some(V3Runtime::new(host, writer));
}

/// The keyring's place on Windows: a DPAPI-protected value under
/// `HKCU\<KEYRING_SUBKEY>`. `Local Settings` never roams with a roaming
/// profile, so an older copy of the blob can't come back from another
/// machine (a keyring rollback), and it stays with the local database.
#[cfg(windows)]
pub const KEYRING_SUBKEY: &str = if crate::build_identity::DEVELOPER {
    r"Software\Classes\Local Settings\Software\EternalMonitor Dev\credstore"
} else {
    r"Software\Classes\Local Settings\Software\EternalMonitor\credstore"
};
#[cfg(windows)]
pub const KEYRING_VALUE: &str = "keyring";

#[cfg(windows)]
fn keyring() -> eternal_credstore::keyring::DpapiRegistry {
    #[cfg(test)]
    assert!(!temporary_pairings(), "a fixture reached the OS keyring");
    eternal_credstore::keyring::DpapiRegistry::new(KEYRING_SUBKEY, KEYRING_VALUE)
}

/// The keyring on a Mac: one item in the data-protection Keychain. Only the
/// signed app can open it.
#[cfg(target_os = "macos")]
fn keyring() -> eternal_credstore::keyring::MacKeychain {
    #[cfg(test)]
    assert!(!temporary_pairings(), "a fixture reached the OS keyring");
    eternal_credstore::keyring::MacKeychain::new(
        if crate::build_identity::DEVELOPER {
            "com.sidebandstudio.eternalmonitor.machost.dev.transport-v3"
        } else {
            "com.sidebandstudio.eternalmonitor.machost.transport-v3"
        },
        "keyring",
    )
}

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn keyring() -> linux::DesktopKeyring {
    linux::DesktopKeyring
}

/// The `transport_v3` setting: turns v3 on, with the pairings unavailable if
/// they can't be opened.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub fn enable(shared: &crate::control::SharedControl) {
    #[cfg(feature = "test-hooks")]
    if temporary_pairings() {
        let mut id = [0u8; 16];
        eternal_wire::v3::SystemRandom::default().fill(&mut id);
        return enable_with(
            shared,
            id,
            eternal_credstore::disk::MemDisk::new(),
            eternal_credstore::keyring::MemKeyring::flushing(),
            || Box::new(eternal_wire::v3::SystemRandom::default()),
        );
    }
    let Some(dir) = store_dir() else {
        return turn_on_without_pairings(shared, "no folder for them".into());
    };
    enable_in(shared, &dir, keyring());
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn enable(_: &crate::control::SharedControl) {
    warn!("The v3 transport setting is on, but there is no OS keyring for it on this platform");
}

/// Whether no device was ever paired with the keys in `dir`, for certain: there
/// are none, and nothing they were for. False if that can't be told.
#[cfg(any(windows, target_os = "macos", target_os = "linux", test))]
fn never_paired(dir: &std::path::Path, keyring: &impl eternal_credstore::Keyring) -> bool {
    let nothing_kept = match std::fs::read_dir(dir) {
        // The first start makes the id before it makes the keys.
        Ok(mut files) => files.all(|file| file.is_ok_and(|file| file.file_name() == "host-id")),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    };
    nothing_kept && matches!(keyring.load(), Ok(None))
}

/// Deletes pairings that can't be read any more, and starts with none. Every
/// iPad pairs again.
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub fn start_over(shared: &crate::control::SharedControl) -> std::io::Result<()> {
    #[cfg(feature = "test-hooks")]
    if temporary_pairings() {
        // Starting a fresh in-memory host already replaces every record.
        // In particular, never delete the installed host's system keyring.
        enable(shared);
        return remove(shared, None).map_err(std::io::Error::other);
    }
    let never_paired = store_dir().is_some_and(|dir| never_paired(&dir, &keyring()));
    keyring().delete()?;
    if let Some(id) = store_dir().map(|dir| dir.join("host-id")) {
        if std::fs::read(&id).is_ok_and(|id| id.len() != 16) {
            std::fs::remove_file(&id)?;
        }
    }
    shared.pairing.lock().ipads.starts_over(never_paired);
    enable(shared);
    // Nothing from before pairs anyone either.
    remove(shared, None).map_err(std::io::Error::other)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn start_over(_: &crate::control::SharedControl) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// [`enable`] with the store in `dir` and this keyring.
pub fn enable_in(
    shared: &crate::control::SharedControl,
    dir: &std::path::Path,
    keyring: impl eternal_credstore::Keyring + Send + 'static,
) {
    shared.pairing.lock().ipads.beside_the_keys(dir);
    let mut rng = eternal_wire::v3::SystemRandom::default();
    // The iPads know this PC by its id. Another one would turn them all away
    // without a word.
    let is_missing = matches!(dir.join("host-id").try_exists(), Ok(false));
    let had_one = match keyring.load() {
        Ok(keys) => keys.is_some(),
        Err(error) => error.kind() != std::io::ErrorKind::Unsupported,
    };
    if is_missing && had_one {
        return turn_on_without_pairings(shared, "host-id is missing".into());
    }
    let opened =
        host_id(dir, &mut rng).and_then(|id| Ok((id, eternal_credstore::StdDisk::new(dir)?)));
    match opened {
        Ok((id, disk)) => enable_with(shared, id, disk, keyring, || {
            Box::new(eternal_wire::v3::SystemRandom::default())
        }),
        Err(error) => turn_on_without_pairings(shared, error.to_string()),
    }
}

/// v3 on with no store at all. No iPad connects with v3, so none hears this
/// host id.
fn turn_on_without_pairings(shared: &crate::control::SharedControl, reason: String) {
    let mut id = [0u8; 16];
    eternal_wire::v3::SystemRandom::default().fill(&mut id);
    turn_on(shared, id, None, Pairings::Unavailable(reason), None);
}

#[cfg(test)]
mod tests;
