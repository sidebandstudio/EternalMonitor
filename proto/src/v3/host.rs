//! The host's session table for v3 reconnects, as a sans-IO state machine.
//!
//! Callers feed it datagrams and the current time and act on the
//! [`HostOutput`]s it returns. It never reads a clock, a socket or a disk:
//! `now` is any monotonic [`Duration`], so tests drive it on a simulated
//! clock. Durable work (the timestamp, Finalize, Remove) stays with the
//! caller, which answers in steps:
//!
//! 1. [`HostOutput::ConfirmRequested`]: a valid `SessionConfirm` arrived for a
//!    pending session. The caller checks whether its record's Finalize would
//!    conflict, then either
//!    - calls [`HostSessions::commit`], or
//!    - calls [`HostSessions::prepare_refusal`], which keeps only the send key
//!      and destroys the pending session, retires the record durably (the
//!      invalidation procedure, whose step 1 may call
//!      [`HostSessions::revoke`]), and then calls [`HostSessions::refuse`].
//!
//!    The decision must come within the pending session's lifetime. If the
//!    pending session is replaced or times out first, a
//!    [`HostOutput::ConfirmCancelled`] says so, and a late answer does
//!    nothing.
//! 2. [`HostOutput::Committed`]: the old session's keys are gone and the new
//!    one is live. The caller persists the timestamp, runs the input
//!    cutover, sends an IDR, and finalizes a pending record durably.
//! 3. [`HostSessions::ack`]: only then, the `SessionConfirmAck` goes out.
//!
//! Message 1 work is budgeted before any Diffie-Hellman: unknown `dev_id`s
//! are dropped uncharged, known ones are limited per source IP, and cached
//! answers (message 2, `Stale`) have their own per-source budgets, so
//! replays from other sources never use up the iPad's.
//!
//! Per `dev_id` there is at most one live and one pending session. Every
//! packet for a `session_id` whose keys are gone is dropped without a reply.
//! Application records only flow under a committed session.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use super::cookie::{self, CookieJar, CookieMode, LoadMeter};
use super::handshake::Responder;
use super::record::{Opener, RecordHeader, Sealer, RECORD_OVERHEAD};
use super::wire::{
    self, Accept, Declined, HelloPayload, Msg1, Msg2Payload, SessionMessage, SlotStatus, V3Kind,
};
use super::{
    Id16, Key32, Random, Zeroizing, MAX_RECORDS_PER_DIRECTION, MAX_TIMESTAMP_US, SESSION_ID_FLAG,
    SESSION_MAX_AGE,
};
use crate::v2::control::ByeReason;

/// Timing and limits. The defaults are the spec's numbers.
#[derive(Debug, Clone)]
pub struct HostConfig {
    pub host_id: Id16,
    /// How long a pending session waits for its `SessionConfirm` and the
    /// caller's decision on it.
    pub pending_lifetime: Duration,
    /// How long a timed-out message 1 is remembered and dropped.
    pub expired_msg1_lifetime: Duration,
    /// Shortest gap between two resends of a cached answer (message 2, or
    /// `Stale`, `TooNew` and `PairAgain`) to one address.
    pub msg2_resend_interval: Duration,
    /// New `Stale` answers per `dev_id` per second, and as many again for
    /// each address that sends message 1s with a valid cookie.
    pub stale_per_second: u32,
    /// Authenticated message 1s per `dev_id` per second that get no answer
    /// (over its budget, a late copy, a timestamp past the ceiling) and are
    /// still remembered, so their replays cost no crypto. Past it, they're
    /// dropped without being remembered.
    pub unanswered_per_second: u32,
    /// Credentials the host holds at most. With the two budgets above it
    /// sizes the table of remembered message 1s.
    pub max_credentials: usize,
    /// Shortest gap between two re-sealed `SessionConfirmAck`s.
    pub confirm_ack_interval: Duration,
    /// How long a sealed `SessionRefused` is kept: resent on the
    /// [`REFUSAL_RESENDS`] schedule, and to confirm retries from its address.
    pub refusal_lifetime: Duration,
    /// Shortest gap between two resends of it to confirm retries.
    pub refusal_resend_interval: Duration,
    /// Message 1s for a known `dev_id` per source per second, before any
    /// Diffie-Hellman. The source is [`PeerAddr::rate_bucket`]. Sources that
    /// don't fit the table share one budget of the same size.
    pub msg1_per_second: u32,
    /// Authenticated message 1s answered (each costs a Diffie-Hellman for
    /// message 2) per second, host-wide. Charged only after message 1
    /// authenticates, so forged message 1s can't use it up. A message 1 from
    /// its `dev_id`'s live session address doesn't count against it.
    pub dh_per_second: u32,
    /// Message 1s per second read from a `dev_id`'s live session address,
    /// before authentication. Its reserved budget of `msg1_per_second` is
    /// charged only after authentication.
    pub reserved_precrypto_per_second: u32,
    /// How far ahead of the later of the host's wall clock and the
    /// committed timestamp a message 1 timestamp may be.
    pub max_timestamp_ahead: Duration,
    /// Pending sessions host-wide.
    pub max_pending: usize,
    /// No authenticated packet for this long ends a live session.
    pub liveness_timeout: Duration,
    /// A session's maximum age.
    pub max_age: Duration,
    /// When message 1 must carry a valid cookie for its source.
    pub cookies: CookieMode,
    /// Under load while this many message 1s arrived this second or the one
    /// before, whatever they carry, or half the host-wide Diffie-Hellman
    /// budget is used this second.
    pub cookie_load_msg1_per_second: u32,
}

impl HostConfig {
    pub fn new(host_id: Id16) -> Self {
        Self {
            host_id,
            pending_lifetime: Duration::from_secs(5),
            expired_msg1_lifetime: Duration::from_secs(30),
            msg2_resend_interval: Duration::from_millis(100),
            stale_per_second: 5,
            unanswered_per_second: 5,
            max_credentials: MAX_CREDENTIALS,
            confirm_ack_interval: Duration::from_millis(50),
            refusal_lifetime: Duration::from_secs(5),
            refusal_resend_interval: Duration::from_millis(100),
            msg1_per_second: 20,
            dh_per_second: 200,
            reserved_precrypto_per_second: 2000,
            max_timestamp_ahead: Duration::from_secs(24 * 60 * 60),
            max_pending: 16,
            liveness_timeout: Duration::from_secs(3),
            max_age: SESSION_MAX_AGE,
            cookies: CookieMode::UnderLoad,
            cookie_load_msg1_per_second: 400,
        }
    }
}

/// A peer address. The message 1 rate limits count per [`rate_bucket`]: the
/// source IP, never the port, so one machine can't spread over many
/// buckets, and two machines never share one.
///
/// [`rate_bucket`]: PeerAddr::rate_bucket
pub trait PeerAddr: Clone + Eq + Hash {
    type Bucket: Clone + Eq + Hash;
    fn rate_bucket(&self) -> Self::Bucket;
    /// What a return-routability cookie binds: the exact source, IP and
    /// port, so a cookie proves the iPad receives at that address.
    fn cookie_input(&self) -> Vec<u8>;
}

impl PeerAddr for SocketAddr {
    type Bucket = IpAddr;

    /// The full IP address; a v4-mapped IPv6 address counts as its IPv4
    /// address. Prefixes aren't grouped: Tailscale nodes, link-local
    /// addresses and SLAAC hosts on one LAN all share a /64.
    fn rate_bucket(&self) -> IpAddr {
        match self.ip() {
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(v6),
            },
            v4 => v4,
        }
    }

    /// The IP as [`rate_bucket`](Self::rate_bucket) normalizes it (4 or 16
    /// bytes), then the port, little-endian.
    fn cookie_input(&self) -> Vec<u8> {
        let mut out = match self.rate_bucket() {
            IpAddr::V4(v4) => v4.octets().to_vec(),
            IpAddr::V6(v6) => v6.octets().to_vec(),
        };
        out.extend_from_slice(&self.port().to_le_bytes());
        out
    }
}

#[cfg(any(test, feature = "test-hooks"))]
impl PeerAddr for u32 {
    type Bucket = u32;
    fn rate_bucket(&self) -> u32 {
        *self
    }
    fn cookie_input(&self) -> Vec<u8> {
        self.to_le_bytes().to_vec()
    }
}

/// What the host's credential store answers. Phase 2 backs this with the
/// record database; tests back it with a map. Every method is called on the
/// receive path, before any rate limit for unknown `dev_id`s, so each must
/// be an in-memory lookup: no disk or network I/O.
pub trait HostCredentials {
    /// `K_dev` for a `dev_id` the host accepts for reconnects (an active or
    /// pending record). `None` drops message 1 before any Diffie-Hellman.
    fn key(&self, dev_id: &Id16) -> Option<Zeroizing<Key32>>;
    /// The last committed timestamp for this `dev_id`, or 0.
    fn last_committed_timestamp(&self, dev_id: &Id16) -> u64;
    /// The HelloAck fields for message 2. `session_id` is filled in here.
    /// `hello` is what the device asks for.
    fn accept_template(&self, dev_id: &Id16, hello: &HelloPayload) -> Accept;
    /// The slot status for a `SessionConfirmAck` or `SessionRefused`.
    fn slot_status(&self, dev_id: &Id16) -> SlotStatus;
}

/// Why a session's keys were destroyed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    /// A newer session for the same `dev_id` committed.
    Superseded,
    /// The host user removed the record.
    Revoked,
    /// No authenticated packet within the liveness timeout.
    Liveness,
    /// The session reached its maximum age.
    Expired,
    /// A direction reached its record counter limit.
    Exhausted,
    /// The iPad sent a sealed BYE. One that says the iPad connects again
    /// ([`ByeReason::Superseded`]) is delivered instead.
    PeerBye,
    /// The host is shutting down.
    Shutdown,
    /// The host ended it, and tells the iPad why with this BYE.
    Host(ByeReason),
}

/// `Debug` shows a delivered body's length, not its bytes.
#[derive(Clone, PartialEq, Eq)]
pub enum HostOutput<A> {
    Send {
        to: A,
        datagram: Vec<u8>,
    },
    /// Answer with [`HostSessions::commit`], or with
    /// [`HostSessions::prepare_refusal`] and [`HostSessions::refuse`].
    ConfirmRequested {
        dev_id: Id16,
        session_id: u32,
    },
    /// A requested decision no longer applies: the pending session was
    /// replaced by a newer attempt, timed out, or was revoked. A later
    /// `commit` or `refuse` for it does nothing.
    ConfirmCancelled {
        dev_id: Id16,
        session_id: u32,
    },
    /// Persist the timestamp, run the input cutover, send an IDR, finalize a
    /// pending record, then call [`HostSessions::ack`].
    Committed {
        dev_id: Id16,
        session_id: u32,
        /// The live session this one replaced; its keys are already gone.
        replaced: Option<u32>,
        timestamp_us: u64,
        hello: HelloPayload,
        peer: A,
    },
    /// An authenticated application message from a live session.
    Deliver {
        dev_id: Id16,
        session_id: u32,
        counter: u64,
        inner_type: u8,
        body: Vec<u8>,
    },
    Closed {
        dev_id: Id16,
        session_id: u32,
        reason: CloseReason,
    },
}

impl<A: std::fmt::Debug> std::fmt::Debug for HostOutput<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Send { to, datagram } => f
                .debug_struct("Send")
                .field("to", to)
                .field("len", &datagram.len())
                .finish(),
            Self::ConfirmRequested { dev_id, session_id } => f
                .debug_struct("ConfirmRequested")
                .field("dev_id", dev_id)
                .field("session_id", session_id)
                .finish(),
            Self::ConfirmCancelled { dev_id, session_id } => f
                .debug_struct("ConfirmCancelled")
                .field("dev_id", dev_id)
                .field("session_id", session_id)
                .finish(),
            Self::Committed {
                dev_id,
                session_id,
                replaced,
                timestamp_us,
                peer,
                ..
            } => f
                .debug_struct("Committed")
                .field("dev_id", dev_id)
                .field("session_id", session_id)
                .field("replaced", replaced)
                .field("timestamp_us", timestamp_us)
                .field("peer", peer)
                .finish_non_exhaustive(),
            Self::Deliver {
                dev_id,
                session_id,
                counter,
                inner_type,
                body,
            } => f
                .debug_struct("Deliver")
                .field("dev_id", dev_id)
                .field("session_id", session_id)
                .field("counter", counter)
                .field("inner_type", inner_type)
                .field("body_len", &body.len())
                .finish(),
            Self::Closed {
                dev_id,
                session_id,
                reason,
            } => f
                .debug_struct("Closed")
                .field("dev_id", dev_id)
                .field("session_id", session_id)
                .field("reason", reason)
                .finish(),
        }
    }
}

type Digest = [u8; 32];

/// Identifies a message 1 by its authenticated content only: `dev_id` (bound
/// through the prologue) and the Noise message. The HELLO2 shell around it
/// doesn't count, so changing shell bytes never makes a new message 1.
fn msg1_key(msg1: &Msg1<'_>) -> Digest {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    ctx.update(&msg1.dev_id);
    ctx.update(msg1.noise);
    let mut out = [0u8; 32];
    out.copy_from_slice(ctx.finish().as_ref());
    out
}

struct PendingSession<A: PeerAddr> {
    session_id: u32,
    sealer: Sealer,
    opener: Opener,
    msg1_key: Digest,
    msg2: Vec<u8>,
    /// Where the cached message 2 may go again, and when it last did.
    resends: ResendSlots<A>,
    deadline: Duration,
    timestamp_us: u64,
    hello: HelloPayload,
    /// The source of the newest authenticated `SessionConfirm`: where a
    /// refusal goes, and the live session's first destination. Other
    /// records under a pending session never move it.
    peer: A,
    /// The counter of the confirm that last set `peer`.
    peer_counter: Option<u64>,
    /// A `SessionConfirm` arrived and the caller hasn't answered yet.
    confirming: bool,
}

struct LiveSession<A> {
    session_id: u32,
    sealer: Sealer,
    opener: Opener,
    msg1_key: Digest,
    established: Duration,
    last_rx: Duration,
    peer: A,
    peer_counter: Option<u64>,
    /// The caller called `ack`: everything the commit needed is durable.
    acked: bool,
    /// A `SessionConfirm` retry arrived before that.
    ack_owed: bool,
    last_ack: Option<Duration>,
}

impl<A: Clone> LiveSession<A> {
    /// Follows the peer to a new address, but only for a record newer than
    /// the one that last moved it, so a delayed copy can't move it back.
    fn follow(&mut self, from: &A, counter: u64) {
        if self.peer_counter.is_none_or(|c| counter > c) {
            self.peer = from.clone();
            self.peer_counter = Some(counter);
        }
    }
}

struct Device<A: PeerAddr> {
    live: Option<LiveSession<A>>,
    pending: Option<PendingSession<A>>,
    /// The message 1 budget for the live session's own address, apart from
    /// every shared budget: a high cap before authentication, and the
    /// per-source limit charged only after it.
    reserved_precrypto: RateWindow,
    reserved: RateWindow,
    /// The newest timestamp committed in memory, in case the caller hasn't
    /// persisted it yet.
    committed_timestamp: u64,
}

impl<A: PeerAddr> Default for Device<A> {
    fn default() -> Self {
        Self {
            live: None,
            pending: None,
            reserved_precrypto: RateWindow {
                start: Duration::ZERO,
                count: 0,
            },
            reserved: RateWindow {
                start: Duration::ZERO,
                count: 0,
            },
            committed_timestamp: 0,
        }
    }
}

/// A refused pending session between [`HostSessions::prepare_refusal`] and
/// [`HostSessions::refuse`]: its send key and where to send, nothing else.
struct RefusalContext<A> {
    dev_id: Id16,
    session_id: u32,
    peer: A,
    sealer: Sealer,
    deadline: Duration,
}

/// When a sealed `SessionRefused` is sent again, after the first send, to
/// the address that confirmed. An abandoned attempt sends nothing, so these
/// don't wait for a retry.
pub const REFUSAL_RESENDS: [Duration; 5] = [
    Duration::from_millis(100),
    Duration::from_millis(300),
    Duration::from_millis(700),
    Duration::from_millis(1500),
    Duration::from_millis(3100),
];

/// A sealed `SessionRefused` kept for resending after its keys are gone.
struct Refusal<A> {
    session_id: u32,
    peer: A,
    sealed: Vec<u8>,
    first_sent: Duration,
    /// Next entry of [`REFUSAL_RESENDS`].
    next_resend: usize,
    until: Duration,
    last_sent: Duration,
}

#[derive(Clone, Copy)]
struct RateWindow {
    start: Duration,
    count: u32,
}

impl RateWindow {
    fn allow(&mut self, now: Duration, limit: u32) -> bool {
        if now.saturating_sub(self.start) >= Duration::from_secs(1) {
            *self = RateWindow {
                start: now,
                count: 0,
            };
        }
        if self.count >= limit {
            return false;
        }
        self.count += 1;
        true
    }
}

/// One `dev_id`'s rate windows for message 1s with a valid cookie, per
/// exact address. Only the holder of that `dev_id`'s key can reach them,
/// and each of its addresses has its own window, so recorded copies
/// replayed from an address it used before never use up the one it's on
/// now. Addresses beyond [`MAX_COOKIE_ADDRESSES`] share one more.
struct AddressWindows<A> {
    windows: Vec<(A, RateWindow)>,
    overflow: RateWindow,
}

/// Addresses with a window of their own in each [`AddressWindows`]: a
/// phone may move between Wi-Fi, cellular and a rebound NAT port within a
/// second.
const MAX_COOKIE_ADDRESSES: usize = 4;

impl<A: Clone + Eq> AddressWindows<A> {
    fn new(now: Duration) -> Self {
        Self {
            windows: Vec::new(),
            overflow: RateWindow {
                start: now,
                count: 0,
            },
        }
    }

    fn allow(&mut self, now: Duration, address: &A, limit: u32) -> bool {
        // A window a second old is spent; it frees its place.
        self.windows
            .retain(|(_, w)| now.saturating_sub(w.start) < Duration::from_secs(1));
        if let Some((_, window)) = self.windows.iter_mut().find(|(a, _)| a == address) {
            return window.allow(now, limit);
        }
        if self.windows.len() < MAX_COOKIE_ADDRESSES {
            let mut window = RateWindow {
                start: now,
                count: 0,
            };
            let allowed = window.allow(now, limit);
            self.windows.push((address.clone(), window));
            return allowed;
        }
        self.overflow.allow(now, limit)
    }

    /// Nothing in it is in use any more.
    fn idle(&self, now: Duration) -> bool {
        let spent = |w: &RateWindow| now.saturating_sub(w.start) >= Duration::from_secs(1);
        self.windows.iter().all(|(_, w)| spent(w)) && spent(&self.overflow)
    }
}

/// Per-`dev_id` budget for answers that make no pending session (`Stale`,
/// `TooNew`, `PairAgain`), with recent answers cached so a replayed message 1
/// is answered without another Diffie-Hellman.
struct StaleBudget<A: PeerAddr> {
    window: RateWindow,
    /// The same budget again per exact address, for message 1s with a
    /// valid cookie: only the holder of this `dev_id`'s key can send those,
    /// so replays from elsewhere never use it up.
    verified: AddressWindows<A>,
    /// Message 1s remembered without an answer.
    unanswered: RateWindow,
    /// Newest last.
    cached: Vec<CachedAnswer<A>>,
}

struct CachedAnswer<A> {
    key: Digest,
    msg2: Vec<u8>,
    /// Where it may be resent, and when it last was.
    resends: ResendSlots<A>,
    until: Duration,
}

/// Cached `Stale` answers per `dev_id`.
const MAX_CACHED_STALE: usize = 8;

/// Per-source rate windows, expired in insertion order (O(1) per source).
/// An unexpired window is never evicted: when the table is full, sources
/// that don't fit share one overflow budget, so evicting can never reset a
/// source's count.
pub(super) struct SourceLimiter<B> {
    windows: HashMap<B, RateWindow>,
    order: VecDeque<(B, Duration)>,
    overflow: RateWindow,
    limit: u32,
}

impl<B: Clone + Eq + Hash> SourceLimiter<B> {
    pub(super) fn new(limit: u32) -> Self {
        Self {
            windows: HashMap::new(),
            order: VecDeque::new(),
            overflow: RateWindow {
                start: Duration::ZERO,
                count: 0,
            },
            limit,
        }
    }

    fn expire(&mut self, now: Duration) {
        while let Some((bucket, start)) = self.order.front() {
            if now.saturating_sub(*start) < Duration::from_secs(1) {
                break;
            }
            if self.windows.get(bucket).is_some_and(|w| w.start == *start) {
                self.windows.remove(bucket);
            }
            self.order.pop_front();
        }
    }

    pub(super) fn allow(&mut self, now: Duration, bucket: &B) -> bool {
        self.expire(now);
        if let Some(window) = self.windows.get_mut(bucket) {
            return window.allow(now, self.limit);
        }
        if self.windows.len() >= MAX_RATE_ENTRIES {
            return self.overflow.allow(now, self.limit);
        }
        let mut window = RateWindow {
            start: now,
            count: 0,
        };
        let allowed = window.allow(now, self.limit);
        self.windows.insert(bucket.clone(), window);
        self.order.push_back((bucket.clone(), now));
        allowed
    }

    pub(super) fn prune(&mut self, now: Duration) {
        self.expire(now);
    }
}

/// Times per key with a fixed capacity. A full table takes no new keys, so
/// no key's allowance is ever reset by eviction.
struct BoundedTimes<B> {
    times: HashMap<B, Duration>,
    capacity: usize,
}

impl<B: Clone + Eq + Hash> BoundedTimes<B> {
    fn new(capacity: usize) -> Self {
        Self {
            times: HashMap::new(),
            capacity,
        }
    }

    fn get(&self, key: &B) -> Option<Duration> {
        self.times.get(key).copied()
    }

    fn is_full(&self) -> bool {
        self.times.len() >= self.capacity
    }

    /// Records `at` for `key`. A new key is refused when full.
    fn insert(&mut self, key: B, at: Duration) -> bool {
        if !self.times.contains_key(&key) && self.is_full() {
            return false;
        }
        self.times.insert(key, at);
        true
    }
}

/// Where a cached message 2 may be resent, at most once per interval each:
/// the exact address its message 1 came from, and addresses that came back
/// with a valid cookie. A cookie opens only under the handshake's own key
/// and is bound to its `dev_id` (or QR window), so only the holder of that
/// key can admit an address: spoofed copies from elsewhere get a cookie
/// reply and use none of this. Addresses beyond the capacity share
/// one more allowance.
pub(super) struct ResendSlots<A> {
    sent: BoundedTimes<A>,
    overflow: Option<Duration>,
}

impl<A: Clone + Eq + Hash> ResendSlots<A> {
    /// Message 2 just went to `origin`.
    pub(super) fn new(origin: A, now: Duration) -> Self {
        let mut sent = BoundedTimes::new(MAX_MSG2_SOURCES);
        sent.insert(origin, now);
        Self {
            sent,
            overflow: None,
        }
    }

    /// Whether `to` may have resends without showing a cookie.
    pub(super) fn admitted(&self, to: &A) -> bool {
        self.sent.get(to).is_some()
    }

    /// Whether a resend to `to` (admitted, or with a valid cookie) is due,
    /// and if so records it.
    pub(super) fn due(&mut self, to: &A, now: Duration, interval: Duration) -> bool {
        match self.sent.get(to) {
            Some(t) => {
                let due = now.saturating_sub(t) >= interval;
                if due {
                    self.sent.insert(to.clone(), now);
                }
                due
            }
            None if !self.sent.is_full() => self.sent.insert(to.clone(), now),
            None => {
                let due = self
                    .overflow
                    .is_none_or(|t| now.saturating_sub(t) >= interval);
                if due {
                    self.overflow = Some(now);
                }
                due
            }
        }
    }
}

/// Sources tracked by each per-source limit.
const MAX_RATE_ENTRIES: usize = 1024;
/// Addresses a pending message 2 (or a pairing's) may be resent to, each
/// with its own allowance.
const MAX_MSG2_SOURCES: usize = 16;
/// Remembered timed-out message 1s.
const MAX_EXPIRED_MSG1: usize = 4096;
/// Credentials a host holds at most, across every slot.
pub const MAX_CREDENTIALS: usize = 64;

/// The size of the remembered message 1 table. Each budget window lasts at
/// least 1 s, so the entries still remembered after `expired_msg1_lifetime`
/// come from at most `ceil(lifetime) + 1` windows per `dev_id`, each adding
/// at most `(2 + MAX_COOKIE_ADDRESSES) × stale_per_second +
/// unanswered_per_second` (the Stale budget, and the per-address lanes for
/// message 1s with a cookie with their shared one). When more `dev_id`s
/// than `max_credentials` fill it, no new answer is given and nothing
/// unexpired is evicted.
fn answered_capacity(config: &HostConfig) -> usize {
    let lifetime = config.expired_msg1_lifetime;
    let windows = lifetime.as_secs() + u64::from(lifetime.subsec_nanos() > 0) + 1;
    let lanes = 2 + MAX_COOKIE_ADDRESSES as u64;
    let per_window =
        lanes * u64::from(config.stale_per_second) + u64::from(config.unanswered_per_second);
    usize::try_from(windows.saturating_mul(per_window))
        .unwrap_or(usize::MAX)
        .saturating_mul(config.max_credentials)
}

pub struct HostSessions<A: PeerAddr> {
    config: HostConfig,
    rng: Box<dyn Random + Send>,
    devices: HashMap<Id16, Device<A>>,
    sessions: HashMap<u32, Id16>,
    expired_msg1: HashMap<Digest, Duration>,
    refusal_contexts: Vec<RefusalContext<A>>,
    refusals: Vec<Refusal<A>>,
    msg1_rate: SourceLimiter<A::Bucket>,
    /// Message 1 reads per `dev_id` and exact address, for those with a
    /// valid cookie: only the holder of that `dev_id`'s key can send them,
    /// so spoofing the iPad's IP from another port, or another device's own
    /// traffic, never uses up its reads. Only for credentials the host has.
    verified_reads: HashMap<Id16, AddressWindows<A>>,
    stale: HashMap<Id16, StaleBudget<A>>,
    /// Message 1s that already got a `Stale`, `TooNew` or `PairAgain`
    /// answer, for 30 s, with expiry order. A recognised replay whose cached
    /// answer is gone is dropped without a Diffie-Hellman.
    answered: HashMap<Digest, Duration>,
    answered_order: VecDeque<(Digest, Duration)>,
    /// Entries `answered` holds at most: what [`HostSessions::new`] derives
    /// from the config.
    answered_capacity: usize,
    dh_budget: RateWindow,
    /// The host's wall clock: µs since the Unix epoch at a given `now`.
    wall_clock: (Duration, u64),
    msg1_reads: u64,
    dh_performed: u64,
    /// The cookie secrets and the reply budget.
    cookies: CookieJar,
    /// Message 1 arrivals, for the load test.
    arrivals: LoadMeter,
    cookie_replies: u64,
}

impl<A: PeerAddr> HostSessions<A> {
    /// `wall_us` is the host's wall clock, in µs since the Unix epoch, at
    /// `now`. Message 1 timestamps are bounded against it.
    pub fn new(
        config: HostConfig,
        rng: Box<dyn Random + Send>,
        now: Duration,
        wall_us: u64,
    ) -> Self {
        let mut rng = rng;
        let cookies = CookieJar::new(now, rng.as_mut());
        Self {
            cookies,
            arrivals: LoadMeter::new(now),
            cookie_replies: 0,
            answered_capacity: answered_capacity(&config),
            msg1_rate: SourceLimiter::new(config.msg1_per_second),
            verified_reads: HashMap::new(),
            config,
            rng,
            devices: HashMap::new(),
            sessions: HashMap::new(),
            expired_msg1: HashMap::new(),
            refusal_contexts: Vec::new(),
            refusals: Vec::new(),
            stale: HashMap::new(),
            answered: HashMap::new(),
            answered_order: VecDeque::new(),
            dh_budget: RateWindow {
                start: Duration::ZERO,
                count: 0,
            },
            wall_clock: (now, wall_us),
            msg1_reads: 0,
            dh_performed: 0,
        }
    }

    /// Steps the host's wall clock: `wall_us` at `now`.
    pub fn set_wall_clock(&mut self, now: Duration, wall_us: u64) {
        self.wall_clock = (now, wall_us);
    }

    /// The latest message 1 timestamp accepted: the later of the host's wall
    /// clock and the committed timestamp, plus
    /// [`HostConfig::max_timestamp_ahead`]. Measured from the committed
    /// value too, so a host clock behind it never locks the device out.
    fn timestamp_limit(&self, now: Duration, committed: u64) -> u64 {
        let (at, wall) = self.wall_clock;
        let elapsed = u64::try_from(now.saturating_sub(at).as_micros()).unwrap_or(u64::MAX);
        let ahead = u64::try_from(self.config.max_timestamp_ahead.as_micros()).unwrap_or(u64::MAX);
        wall.saturating_add(elapsed)
            .max(committed)
            .saturating_add(ahead)
    }

    /// Message 1s read (authenticated or not) so far.
    pub fn msg1_reads(&self) -> u64 {
        self.msg1_reads
    }

    /// Cookie replies sent so far.
    pub fn cookie_replies(&self) -> u64 {
        self.cookie_replies
    }

    /// Whether message 1 needs a cookie now: always or never as configured,
    /// otherwise while many message 1s are arriving, or half the host-wide
    /// Diffie-Hellman budget is used this second.
    pub fn under_load(&self, now: Duration) -> bool {
        match self.config.cookies {
            CookieMode::Always => true,
            CookieMode::Off => false,
            CookieMode::UnderLoad => {
                self.arrivals
                    .busy(now, self.config.cookie_load_msg1_per_second)
                    || (now.saturating_sub(self.dh_budget.start) < Duration::from_secs(1)
                        && self.dh_budget.count.saturating_mul(2) >= self.config.dh_per_second)
            }
        }
    }

    /// Diffie-Hellman operations performed so far: one per message 2
    /// written, whether it accepts or answers `Stale`, `TooNew` or
    /// `PairAgain`.
    pub fn handshakes_performed(&self) -> u64 {
        self.dh_performed
    }

    pub fn config(&self) -> &HostConfig {
        &self.config
    }

    /// The live session for `dev_id`, if any.
    pub fn live_session(&self, dev_id: &Id16) -> Option<u32> {
        self.devices
            .get(dev_id)?
            .live
            .as_ref()
            .map(|l| l.session_id)
    }

    /// Where the live session for `dev_id` sends: the source of its newest
    /// authenticated record.
    pub fn live_peer(&self, dev_id: &Id16) -> Option<&A> {
        self.devices.get(dev_id)?.live.as_ref().map(|l| &l.peer)
    }

    /// The pending session for `dev_id`, if any.
    pub fn pending_session(&self, dev_id: &Id16) -> Option<u32> {
        self.devices
            .get(dev_id)?
            .pending
            .as_ref()
            .map(|p| p.session_id)
    }

    pub fn pending_count(&self) -> usize {
        self.devices
            .values()
            .filter(|d| d.pending.is_some())
            .count()
    }

    /// Handles one inbound datagram. Anything that isn't v3 is ignored, so
    /// the caller can offer every datagram here first.
    pub fn handle_datagram(
        &mut self,
        now: Duration,
        from: &A,
        datagram: &[u8],
        creds: &dyn HostCredentials,
    ) -> Vec<HostOutput<A>> {
        let mut out = Vec::new();
        match wire::classify(datagram) {
            V3Kind::Handshake1 => self.handle_msg1(now, from, datagram, creds, &mut out),
            V3Kind::Sealed => self.handle_record(now, from, datagram, creds, &mut out),
            V3Kind::Handshake2 | V3Kind::Other => {}
        }
        out
    }

    fn stale_budget(&mut self, dev_id: &Id16, now: Duration) -> &mut StaleBudget<A> {
        self.stale.entry(*dev_id).or_insert(StaleBudget {
            window: RateWindow {
                start: now,
                count: 0,
            },
            verified: AddressWindows::new(now),
            unanswered: RateWindow {
                start: now,
                count: 0,
            },
            cached: Vec::new(),
        })
    }

    fn handle_msg1(
        &mut self,
        now: Duration,
        from: &A,
        datagram: &[u8],
        creds: &dyn HostCredentials,
        out: &mut Vec<HostOutput<A>>,
    ) {
        let (canon, mac) = cookie::split(datagram);
        let Ok(msg1) = wire::parse_msg1(&canon) else {
            return;
        };
        self.arrivals.record(now);
        let bucket = from.rate_bucket();
        let key = msg1_key(&msg1);
        if self
            .expired_msg1
            .get(&key)
            .is_some_and(|&until| now < until)
        {
            return;
        }
        let verified = mac.is_some_and(|mac| {
            self.cookies.verify(
                now,
                &cookie::session_binding(&msg1.dev_id, &from.cookie_input()),
                &canon,
                &mac,
                self.rng.as_mut(),
            )
        });
        // Under load, nothing answers or reads a message 1 without a valid
        // cookie for its exact source: only a cookie reply goes back, and
        // only for a known dev_id. That covers new message 1s, cached
        // answers and the live address alike.
        if self.under_load(now) && !verified {
            self.send_cookie(now, from, &canon, &msg1.dev_id, creds, out);
            return;
        }
        let dev_id = msg1.dev_id;
        let resend_interval = self.config.msg2_resend_interval;
        let resend = self
            .devices
            .get(&dev_id)
            .and_then(|d| d.pending.as_ref())
            .filter(|p| p.msg1_key == key)
            .map(|p| p.resends.admitted(from));
        if let Some(admitted) = resend {
            // A retry of the message 1 that made this pending session: the
            // cached message 2 again, at most every 100 ms per address. An
            // address other than the one it came from must show a cookie
            // first, load or not, so spoofed copies can't take the
            // allowances the iPad's retries need.
            if !admitted && !verified {
                self.send_cookie(now, from, &canon, &dev_id, creds, out);
                return;
            }
            let p = self
                .devices
                .get_mut(&dev_id)
                .and_then(|d| d.pending.as_mut())
                .expect("checked above");
            if p.resends.due(from, now, resend_interval) {
                out.push(HostOutput::Send {
                    to: from.clone(),
                    datagram: p.msg2.clone(),
                });
            }
            return;
        }
        if self
            .devices
            .get(&dev_id)
            .and_then(|d| d.live.as_ref())
            .is_some_and(|l| l.msg1_key == key)
        {
            return;
        }
        let cached = self.stale.get(&dev_id).and_then(|b| {
            b.cached
                .iter()
                .find(|c| c.key == key && now < c.until)
                .map(|c| c.resends.admitted(from))
        });
        if let Some(admitted) = cached {
            // A replay of a message 1 that got an answer without a pending
            // session: the cached answer, as for message 2. At most every
            // 100 ms per address, and another address must show a cookie
            // first.
            if !admitted && !verified {
                self.send_cookie(now, from, &canon, &dev_id, creds, out);
                return;
            }
            let answer = self
                .stale
                .get_mut(&dev_id)
                .and_then(|b| b.cached.iter_mut().find(|c| c.key == key && now < c.until))
                .expect("checked above");
            if answer.resends.due(from, now, resend_interval) {
                out.push(HostOutput::Send {
                    to: from.clone(),
                    datagram: answer.msg2.clone(),
                });
            }
            return;
        }
        if self.answered.get(&key).is_some_and(|&until| now < until) {
            // Answered (or deliberately left unanswered) before, and no
            // cached answer is left: replays from anyone cost no crypto, only
            // a cookie reply. Spoofed replays of other message 1s can push an
            // answer out of the cache, so a retry with a valid cookie,
            // which only the holder of that dev_id's key can send, is read
            // and answered again on its address's own lane.
            if !verified {
                self.send_cookie(now, from, &canon, &dev_id, creds, out);
                return;
            }
        }
        // Unknown dev_ids cost nothing and are never charged to a source.
        let Some(k_dev) = creds.key(&dev_id) else {
            return;
        };
        // The live session's own address has a reserved budget, apart from
        // the shared ones; everyone else is limited per source and host-wide.
        let reserved = self.devices.get(&dev_id).is_some_and(|d| {
            d.live
                .as_ref()
                .is_some_and(|l| l.peer.rate_bucket() == bucket)
        });
        // Before authentication: cheap per-source limits only. Past the
        // live address's own cap, it falls back to the shared per-source
        // path rather than being dropped.
        let mut reserved = reserved;
        if reserved {
            let cap = self.config.reserved_precrypto_per_second;
            let device = self.devices.get_mut(&dev_id).expect("has a live session");
            if !device.reserved_precrypto.allow(now, cap) {
                reserved = false;
            }
        }
        if !reserved {
            // A message 1 with a valid cookie is limited per exact address;
            // without one, per IP. One the IP's limit refuses gets a cookie
            // reply, so spoofing the iPad's IP never keeps it from a read.
            let limit = self.config.msg1_per_second;
            let allowed = if verified {
                self.verified_reads
                    .entry(dev_id)
                    .or_insert_with(|| AddressWindows::new(now))
                    .allow(now, from, limit)
            } else {
                self.msg1_rate.allow(now, &bucket)
            };
            if !allowed {
                if !verified {
                    self.send_cookie(now, from, &canon, &dev_id, creds, out);
                }
                return;
            }
        }
        let has_pending = self
            .devices
            .get(&dev_id)
            .is_some_and(|d| d.pending.is_some());
        if !has_pending && self.pending_count() >= self.config.max_pending {
            return;
        }
        self.msg1_reads += 1;
        let Ok(responder) = Responder::read_msg1(&msg1, &k_dev, &self.config.host_id) else {
            return;
        };
        drop(k_dev);
        // Authenticated. The answer is decided first; each kind of answer
        // has its own budget, charged only on its own path.
        let timestamp_us = responder.payload().timestamp_us;
        if timestamp_us >= MAX_TIMESTAMP_US {
            self.remember_unanswered(now, &dev_id, key);
            return;
        }
        let committed = creds.last_committed_timestamp(&dev_id).max(
            self.devices
                .get(&dev_id)
                .map_or(0, |d| d.committed_timestamp),
        );
        let no_pending = if committed >= MAX_TIMESTAMP_US - 1 {
            // A committed value at the ceiling has no valid successor: this
            // key can never connect again. Pairing again issues a new key.
            Some(Msg2Payload::PairAgain)
        } else if let Some(limit) =
            Some(self.timestamp_limit(now, committed)).filter(|&limit| timestamp_us > limit)
        {
            Some(Msg2Payload::TooNew { limit_us: limit })
        } else if timestamp_us <= committed {
            Some(Msg2Payload::Stale {
                stored_timestamp_us: committed,
            })
        } else {
            None
        };
        if let Some(reply) = no_pending {
            let answered = self
                .answer_without_pending(now, from, &dev_id, key, responder, &reply, verified, out);
            if !answered && !verified {
                // Over the shared budget: a cookie reply, so the iPad's own
                // retry comes back on the lane only it can use.
                self.send_cookie(now, from, &canon, &dev_id, creds, out);
            }
            return;
        }
        if let Some(p) = self.devices.get(&dev_id).and_then(|d| d.pending.as_ref()) {
            if timestamp_us <= p.timestamp_us {
                // A late copy from an older attempt: no answer, and its
                // replays cost no crypto from now on.
                self.remember_unanswered(now, &dev_id, key);
                return;
            }
        }
        // A new pending session: only now the budgets that genuine replays
        // and forged message 1s must never reach. Answering costs a
        // Diffie-Hellman. A refusal here isn't remembered, so the iPad's
        // identical retry gets through once the budget allows.
        if reserved {
            let limit = self.config.msg1_per_second;
            let device = self.devices.get_mut(&dev_id).expect("has a live session");
            if !device.reserved.allow(now, limit) {
                return;
            }
        } else if !self.dh_budget.allow(now, self.config.dh_per_second) {
            return;
        }
        let hello = responder.payload().clone();
        let session_id = self.allocate_session_id();
        let mut accept = creds.accept_template(&dev_id, &hello);
        accept.session_id = session_id;
        self.dh_performed += 1;
        let Ok((msg2, Some(keys))) = responder.write_msg2(&Msg2Payload::Accept(accept)) else {
            return;
        };
        let (sealer, opener) = keys.responder(session_id);
        // A newer attempt replaces the pending one, even while its
        // confirmation is being decided.
        self.destroy_pending(&dev_id, now, out);
        self.sessions.insert(session_id, dev_id);
        self.devices.entry(dev_id).or_default().pending = Some(PendingSession {
            session_id,
            sealer,
            opener,
            msg1_key: key,
            msg2: msg2.clone(),
            resends: ResendSlots::new(from.clone(), now),
            deadline: now + self.config.pending_lifetime,
            timestamp_us,
            hello,
            peer: from.clone(),
            peer_counter: None,
            confirming: false,
        });
        out.push(HostOutput::Send {
            to: from.clone(),
            datagram: msg2,
        });
    }

    /// A cookie reply to `msg1` (without its cookie) from `from`, if
    /// `dev_id` is known.
    fn send_cookie(
        &mut self,
        now: Duration,
        from: &A,
        msg1: &[u8],
        dev_id: &Id16,
        creds: &dyn HostCredentials,
        out: &mut Vec<HostOutput<A>>,
    ) {
        let Some(k_dev) = creds.key(dev_id) else {
            return;
        };
        let key = cookie::session_key(&k_dev, dev_id);
        let reply = self.cookies.reply(
            now,
            &cookie::session_binding(dev_id, &from.cookie_input()),
            &key,
            super::EXT_SESSION,
            msg1,
            self.rng.as_mut(),
        );
        self.cookie_replies += 1;
        out.push(HostOutput::Send {
            to: from.clone(),
            datagram: reply,
        });
    }

    /// Answers a message 1 with `Stale`, `TooNew` or `PairAgain`, within the
    /// `dev_id`'s budget (its own lane when `verified`), caches the answer,
    /// and remembers the message 1. `false` when an unverified message 1 is
    /// over the budget: it isn't remembered, and the caller asks for a
    /// cookie.
    #[allow(clippy::too_many_arguments)]
    fn answer_without_pending(
        &mut self,
        now: Duration,
        from: &A,
        dev_id: &Id16,
        key: Digest,
        responder: Responder,
        reply: &Msg2Payload,
        verified: bool,
        out: &mut Vec<HostOutput<A>>,
    ) -> bool {
        self.expire_answered(now);
        if self.answered.len() >= self.answered_capacity && !self.answered.contains_key(&key) {
            // Full of unexpired entries: refuse new work rather than forget
            // a message 1 that was already answered.
            return true;
        }
        let limit = self.config.stale_per_second;
        let budget = self.stale_budget(dev_id, now);
        let allowed = if verified {
            budget.verified.allow(now, from, limit)
        } else {
            budget.window.allow(now, limit)
        };
        if !allowed {
            if !verified {
                return false;
            }
            // Over its own lane: no answer, but remembered within its own
            // budget, so its replays cost no crypto.
            self.remember_unanswered(now, dev_id, key);
            return true;
        }
        self.dh_performed += 1;
        let Ok((msg2, _)) = responder.write_msg2(reply) else {
            return true;
        };
        let until = now + self.config.expired_msg1_lifetime;
        let resends = ResendSlots::new(from.clone(), now);
        let budget = self.stale_budget(dev_id, now);
        if budget.cached.len() >= MAX_CACHED_STALE {
            budget.cached.remove(0);
        }
        budget.cached.push(CachedAnswer {
            key,
            msg2: msg2.clone(),
            resends,
            until,
        });
        self.remember_answered(now, key);
        out.push(HostOutput::Send {
            to: from.clone(),
            datagram: msg2,
        });
        true
    }

    /// Remembers an authenticated message 1 for 30 s, so its replays are
    /// dropped before any crypto. Always queued, also when replacing an
    /// expired entry for the same message 1, so every entry expires. When
    /// the table is full of unexpired entries, nothing is evicted.
    ///
    /// Each `dev_id` adds at most `stale_per_second` answered and
    /// `unanswered_per_second` unanswered entries a second, so the table
    /// holds at most what [`answered_capacity`] allows for.
    fn remember_answered(&mut self, now: Duration, key: Digest) {
        self.expire_answered(now);
        if self.answered.len() >= self.answered_capacity && !self.answered.contains_key(&key) {
            return;
        }
        let until = now + self.config.expired_msg1_lifetime;
        self.answered.insert(key, until);
        self.answered_order.push_back((key, until));
    }

    /// Remembers an authenticated message 1 that got no answer, within the
    /// `dev_id`'s budget for them. Past it, it isn't remembered: a replay is
    /// read again, under the per-source limits, and gets no answer either.
    fn remember_unanswered(&mut self, now: Duration, dev_id: &Id16, key: Digest) {
        let limit = self.config.unanswered_per_second;
        if self.stale_budget(dev_id, now).unanswered.allow(now, limit) {
            self.remember_answered(now, key);
        }
    }

    fn handle_record(
        &mut self,
        now: Duration,
        from: &A,
        datagram: &[u8],
        creds: &dyn HostCredentials,
        out: &mut Vec<HostOutput<A>>,
    ) {
        let Ok(header) = RecordHeader::parse(datagram) else {
            return;
        };
        if let Some(refusal) = self
            .refusals
            .iter_mut()
            .find(|r| r.session_id == header.session_id)
        {
            if refusal.peer == *from
                && now < refusal.until
                && now.saturating_sub(refusal.last_sent) >= self.config.refusal_resend_interval
            {
                refusal.last_sent = now;
                out.push(HostOutput::Send {
                    to: from.clone(),
                    datagram: refusal.sealed.clone(),
                });
            }
            return;
        }
        let Some(&dev_id) = self.sessions.get(&header.session_id) else {
            return;
        };
        let device = self
            .devices
            .get_mut(&dev_id)
            .expect("session maps to a device");

        if let Some(p) = device
            .pending
            .as_mut()
            .filter(|p| p.session_id == header.session_id)
        {
            let Ok(opened) = p.opener.open(datagram) else {
                return;
            };
            // Only SessionConfirm commits, and only a confirm moves the
            // address. Anything else under a pending session is dropped.
            if let Ok(Some(SessionMessage::Confirm)) =
                SessionMessage::parse(opened.inner_type, &opened.body)
            {
                if p.peer_counter.is_none_or(|c| opened.counter > c) {
                    p.peer = from.clone();
                    p.peer_counter = Some(opened.counter);
                }
                if !p.confirming {
                    p.confirming = true;
                    out.push(HostOutput::ConfirmRequested {
                        dev_id,
                        session_id: p.session_id,
                    });
                }
            }
            return;
        }

        let Some(live) = device
            .live
            .as_mut()
            .filter(|l| l.session_id == header.session_id)
        else {
            return;
        };
        if now.saturating_sub(live.established) >= self.config.max_age {
            self.close(now, &dev_id, CloseReason::Expired, out);
            return;
        }
        let Ok(opened) = live.opener.open(datagram) else {
            return;
        };
        live.last_rx = now;
        live.follow(from, opened.counter);
        match SessionMessage::parse(opened.inner_type, &opened.body) {
            Ok(None) => out.push(HostOutput::Deliver {
                dev_id,
                session_id: live.session_id,
                counter: opened.counter,
                inner_type: opened.inner_type,
                body: opened.body,
            }),
            Ok(Some(SessionMessage::Confirm)) => {
                if !live.acked {
                    live.ack_owed = true;
                } else if live
                    .last_ack
                    .is_none_or(|t| now.saturating_sub(t) >= self.config.confirm_ack_interval)
                {
                    Self::send_ack(now, live, &dev_id, creds, out);
                }
            }
            // It connects again over another link: the session waits for that
            // one to take its place, for as long as the caller lets it.
            Ok(Some(SessionMessage::Bye(reason))) if reason == ByeReason::Superseded as u8 => {
                out.push(HostOutput::Deliver {
                    dev_id,
                    session_id: live.session_id,
                    counter: opened.counter,
                    inner_type: opened.inner_type,
                    body: opened.body,
                });
            }
            Ok(Some(SessionMessage::Bye(_))) => {
                let session_id = live.session_id;
                self.sessions.remove(&session_id);
                device.live = None;
                out.push(HostOutput::Closed {
                    dev_id,
                    session_id,
                    reason: CloseReason::PeerBye,
                });
            }
            // Host-to-iPad messages, or a malformed body: drop.
            Ok(Some(_)) | Err(_) => {}
        }
    }

    fn send_ack(
        now: Duration,
        live: &mut LiveSession<A>,
        dev_id: &Id16,
        creds: &dyn HostCredentials,
        out: &mut Vec<HostOutput<A>>,
    ) {
        let message = SessionMessage::ConfirmAck(creds.slot_status(dev_id));
        if let Ok(record) = live
            .sealer
            .seal(message.inner_type(), &message.encode_body())
        {
            live.last_ack = Some(now);
            live.ack_owed = false;
            out.push(HostOutput::Send {
                to: live.peer.clone(),
                datagram: record,
            });
        }
    }

    /// Commits the pending session named by a [`HostOutput::ConfirmRequested`].
    /// Zeroes the live session it replaces. Does nothing if that pending
    /// session is gone or past its lifetime.
    pub fn commit(&mut self, now: Duration, dev_id: &Id16, session_id: u32) -> Vec<HostOutput<A>> {
        let mut out = Vec::new();
        let Some(device) = self.devices.get_mut(dev_id) else {
            return out;
        };
        let Some(p) = device
            .pending
            .as_ref()
            .filter(|p| p.session_id == session_id && p.confirming)
        else {
            return out;
        };
        if now >= p.deadline {
            self.destroy_pending(dev_id, now, &mut out);
            return out;
        }
        let p = device.pending.take().expect("checked above");
        let replaced = device.live.take().map(|old| {
            self.sessions.remove(&old.session_id);
            out.push(HostOutput::Closed {
                dev_id: *dev_id,
                session_id: old.session_id,
                reason: CloseReason::Superseded,
            });
            old.session_id
        });
        device.committed_timestamp = device.committed_timestamp.max(p.timestamp_us);
        device.live = Some(LiveSession {
            session_id,
            sealer: p.sealer,
            opener: p.opener,
            msg1_key: p.msg1_key,
            established: now,
            last_rx: now,
            peer: p.peer.clone(),
            peer_counter: p.peer_counter,
            acked: false,
            ack_owed: false,
            last_ack: None,
        });
        out.push(HostOutput::Committed {
            dev_id: *dev_id,
            session_id,
            replaced,
            timestamp_us: p.timestamp_us,
            hello: p.hello,
            peer: p.peer,
        });
        out
    }

    /// Sends the `SessionConfirmAck` once everything the commit needed is
    /// durable. Later `SessionConfirm` retries get a re-sealed ack.
    pub fn ack(
        &mut self,
        now: Duration,
        dev_id: &Id16,
        session_id: u32,
        creds: &dyn HostCredentials,
    ) -> Vec<HostOutput<A>> {
        let mut out = Vec::new();
        if let Some(live) = self
            .devices
            .get_mut(dev_id)
            .and_then(|d| d.live.as_mut())
            .filter(|l| l.session_id == session_id && !l.acked)
        {
            live.acked = true;
            Self::send_ack(now, live, dev_id, creds, &mut out);
        }
        out
    }

    /// The Hello of the pending session named by a
    /// [`HostOutput::ConfirmRequested`].
    pub fn pending_hello(&self, dev_id: &Id16, session_id: u32) -> Option<&HelloPayload> {
        let pending = self.devices.get(dev_id)?.pending.as_ref()?;
        (pending.session_id == session_id).then_some(&pending.hello)
    }

    /// Answers a [`HostOutput::ConfirmRequested`] with `SessionDeclined`: the
    /// host has no session for this device now. Seals it once under the pending session's send key,
    /// to the confirm's address, and destroys the pending session; nothing
    /// else changes. A lost answer leaves the iPad's attempt to time out.
    /// Does nothing if that pending session is gone or past its lifetime.
    pub fn decline(
        &mut self,
        now: Duration,
        dev_id: &Id16,
        session_id: u32,
        declined: Declined,
    ) -> Vec<HostOutput<A>> {
        let mut out = Vec::new();
        let Some(device) = self.devices.get_mut(dev_id) else {
            return out;
        };
        if !device
            .pending
            .as_ref()
            .is_some_and(|p| p.session_id == session_id && p.confirming && now < p.deadline)
        {
            return out;
        }
        let mut p = device.pending.take().expect("checked above");
        self.sessions.remove(&session_id);
        self.remember_expired(p.msg1_key, now);
        let message = SessionMessage::Declined(declined);
        if let Ok(sealed) = p.sealer.seal(message.inner_type(), &message.encode_body()) {
            out.push(HostOutput::Send {
                to: p.peer.clone(),
                datagram: sealed,
            });
        }
        out
    }

    /// Starts refusing a pending session whose record conflicts at Finalize.
    /// Keeps a send-only context (its send key, its `session_id`, the
    /// confirm's address) and destroys everything else, including the
    /// receive key. Nothing that later ends the `dev_id`'s sessions, such as
    /// [`revoke`](Self::revoke) at step 1 of the invalidation procedure,
    /// touches the context. Returns false if the pending session is gone.
    pub fn prepare_refusal(&mut self, now: Duration, dev_id: &Id16, session_id: u32) -> bool {
        let Some(device) = self.devices.get_mut(dev_id) else {
            return false;
        };
        if !device
            .pending
            .as_ref()
            .is_some_and(|p| p.session_id == session_id && p.confirming && now < p.deadline)
        {
            return false;
        }
        let p = device.pending.take().expect("checked above");
        self.sessions.remove(&session_id);
        self.remember_expired(p.msg1_key, now);
        self.refusal_contexts.push(RefusalContext {
            dev_id: *dev_id,
            session_id,
            peer: p.peer,
            sealer: p.sealer,
            deadline: now + self.config.pending_lifetime,
        });
        true
    }

    /// Seals `SessionRefused` for a prepared refusal. Call it once the record
    /// is retired durably, so `creds.slot_status` carries its tombstone. The
    /// send key is destroyed right after this one seal; only the sealed bytes
    /// are kept, for resending to the same address. A confirming pending
    /// session that wasn't prepared is prepared here first. The live session
    /// is untouched.
    pub fn refuse(
        &mut self,
        now: Duration,
        dev_id: &Id16,
        session_id: u32,
        creds: &dyn HostCredentials,
    ) -> Vec<HostOutput<A>> {
        let mut out = Vec::new();
        let find = |contexts: &[RefusalContext<A>]| {
            contexts
                .iter()
                .position(|c| c.session_id == session_id && c.dev_id == *dev_id)
        };
        let index = match find(&self.refusal_contexts) {
            Some(index) => index,
            None => {
                if !self.prepare_refusal(now, dev_id, session_id) {
                    return out;
                }
                find(&self.refusal_contexts).expect("just prepared")
            }
        };
        let mut context = self.refusal_contexts.swap_remove(index);
        if now >= context.deadline {
            out.push(HostOutput::ConfirmCancelled {
                dev_id: *dev_id,
                session_id,
            });
            return out;
        }
        let message = SessionMessage::Refused(creds.slot_status(dev_id));
        if let Ok(sealed) = context
            .sealer
            .seal(message.inner_type(), &message.encode_body())
        {
            out.push(HostOutput::Send {
                to: context.peer.clone(),
                datagram: sealed.clone(),
            });
            self.refusals.push(Refusal {
                session_id,
                peer: context.peer,
                sealed,
                first_sent: now,
                next_resend: 0,
                until: now + self.config.refusal_lifetime,
                last_sent: now,
            });
        }
        out
    }

    /// Ends every session for `dev_id` at once, with a sealed BYE to a live
    /// one. For Remove, call this at step 1 of the invalidation procedure.
    pub fn revoke(&mut self, now: Duration, dev_id: &Id16) -> Vec<HostOutput<A>> {
        let mut out = Vec::new();
        self.close(now, dev_id, CloseReason::Revoked, &mut out);
        out
    }

    /// Ends every session for `dev_id` on the host's own decision (the
    /// caller's liveness rule, or the end of the stream), with the sealed
    /// BYE `reason` sends: its own for [`CloseReason::Host`],
    /// `HostShuttingDown` for `Shutdown`, `Error` for `Revoked`, `Liveness`
    /// and `Expired`, none otherwise.
    pub fn end(&mut self, now: Duration, dev_id: &Id16, reason: CloseReason) -> Vec<HostOutput<A>> {
        let mut out = Vec::new();
        self.close(now, dev_id, reason, &mut out);
        out
    }

    /// Ends every session, for shutdown.
    pub fn shutdown(&mut self, now: Duration) -> Vec<HostOutput<A>> {
        let mut out = Vec::new();
        let ids: Vec<Id16> = self.devices.keys().copied().collect();
        for dev_id in ids {
            self.close(now, &dev_id, CloseReason::Shutdown, &mut out);
        }
        out
    }

    fn close(
        &mut self,
        now: Duration,
        dev_id: &Id16,
        reason: CloseReason,
        out: &mut Vec<HostOutput<A>>,
    ) {
        // A session that runs out, or that its iPad says goodbye to, says
        // nothing about the one being started with the same key.
        if matches!(
            reason,
            CloseReason::Superseded
                | CloseReason::Revoked
                | CloseReason::Shutdown
                | CloseReason::Host(_)
        ) {
            self.destroy_pending(dev_id, now, out);
        }
        let Some(device) = self.devices.get_mut(dev_id) else {
            return;
        };
        if let Some(mut live) = device.live.take() {
            self.sessions.remove(&live.session_id);
            let bye = match reason {
                CloseReason::Host(bye) => Some(bye),
                CloseReason::Shutdown => Some(ByeReason::HostShuttingDown),
                CloseReason::Revoked | CloseReason::Liveness | CloseReason::Expired => {
                    Some(ByeReason::Error)
                }
                CloseReason::Superseded | CloseReason::Exhausted | CloseReason::PeerBye => None,
            };
            if let Some(bye) = bye {
                let message = SessionMessage::Bye(bye as u8);
                if let Ok(record) = live
                    .sealer
                    .seal(message.inner_type(), &message.encode_body())
                {
                    out.push(HostOutput::Send {
                        to: live.peer.clone(),
                        datagram: record,
                    });
                }
            }
            out.push(HostOutput::Closed {
                dev_id: *dev_id,
                session_id: live.session_id,
                reason,
            });
        }
    }

    /// Destroys the pending session for `dev_id`, if any, and remembers its
    /// message 1 so late copies are dropped. A decision still owed on it is
    /// cancelled.
    fn destroy_pending(&mut self, dev_id: &Id16, now: Duration, out: &mut Vec<HostOutput<A>>) {
        if let Some(p) = self.devices.get_mut(dev_id).and_then(|d| d.pending.take()) {
            self.sessions.remove(&p.session_id);
            self.remember_expired(p.msg1_key, now);
            if p.confirming {
                out.push(HostOutput::ConfirmCancelled {
                    dev_id: *dev_id,
                    session_id: p.session_id,
                });
            }
        }
    }

    fn remember_expired(&mut self, key: Digest, now: Duration) {
        if self.expired_msg1.len() >= MAX_EXPIRED_MSG1 {
            self.expired_msg1.retain(|_, until| *until > now);
            if self.expired_msg1.len() >= MAX_EXPIRED_MSG1 {
                return;
            }
        }
        self.expired_msg1
            .insert(key, now + self.config.expired_msg1_lifetime);
    }

    /// Seals an application message for the live session of `dev_id`.
    /// Returns the destination and the record, or `None` without a live
    /// session or once it hit a limit ([`poll`](Self::poll) then closes it).
    pub fn seal(
        &mut self,
        now: Duration,
        dev_id: &Id16,
        inner_type: u8,
        body: &[u8],
    ) -> Option<(A, Vec<u8>)> {
        let mut record = Vec::with_capacity(RECORD_OVERHEAD + body.len());
        let to = self.seal_into(now, dev_id, inner_type, &[body], &mut record)?;
        Some((to, record))
    }

    /// [`seal`](Self::seal) into a buffer of the caller's, with the body in
    /// parts: for video, where this runs thousands of times a second.
    pub fn seal_into(
        &mut self,
        now: Duration,
        dev_id: &Id16,
        inner_type: u8,
        body: &[&[u8]],
        out: &mut Vec<u8>,
    ) -> Option<A> {
        let live = self.devices.get_mut(dev_id)?.live.as_mut()?;
        if now.saturating_sub(live.established) >= self.config.max_age {
            return None;
        }
        live.sealer.seal_into(inner_type, body, out).ok()?;
        Some(live.peer.clone())
    }

    /// The inner type of a record of `dev_id`'s live session, which stays
    /// to be handled ([`Opener::peek`]).
    pub fn peek(&self, dev_id: &Id16, datagram: &[u8]) -> Option<u8> {
        let live = self.devices.get(dev_id)?.live.as_ref()?;
        live.opener.peek(datagram).ok()
    }

    /// Runs the timers: pending and decision deadlines, liveness, maximum
    /// age, counter limits in both directions, and the expiry of remembered
    /// message 1s, refusals and rate windows. Call it often; every 10-50 ms is
    /// plenty.
    pub fn poll(&mut self, now: Duration) -> Vec<HostOutput<A>> {
        let mut out = Vec::new();
        let ids: Vec<Id16> = self.devices.keys().copied().collect();
        for dev_id in ids {
            let device = &self.devices[&dev_id];
            if device.pending.as_ref().is_some_and(|p| now >= p.deadline) {
                self.destroy_pending(&dev_id, now, &mut out);
            }
            let device = &self.devices[&dev_id];
            if let Some(live) = &device.live {
                let reason = if now.saturating_sub(live.established) >= self.config.max_age {
                    Some(CloseReason::Expired)
                } else if live.sealer.sealed() >= MAX_RECORDS_PER_DIRECTION
                    || live.opener.highest() == Some(MAX_RECORDS_PER_DIRECTION - 1)
                {
                    Some(CloseReason::Exhausted)
                } else if now.saturating_sub(live.last_rx) >= self.config.liveness_timeout {
                    Some(CloseReason::Liveness)
                } else {
                    None
                };
                if let Some(reason) = reason {
                    self.close(now, &dev_id, reason, &mut out);
                }
            }
            let device = &self.devices[&dev_id];
            if device.live.is_none() && device.pending.is_none() {
                self.devices.remove(&dev_id);
            }
        }
        let mut cancelled = Vec::new();
        self.refusal_contexts.retain(|c| {
            let keep = now < c.deadline;
            if !keep {
                cancelled.push(HostOutput::ConfirmCancelled {
                    dev_id: c.dev_id,
                    session_id: c.session_id,
                });
            }
            keep
        });
        out.extend(cancelled);
        self.expired_msg1.retain(|_, until| *until > now);
        // Each sealed refusal goes out again on its schedule, to the address
        // that confirmed, whether or not anything more arrives from there.
        for refusal in &mut self.refusals {
            let mut due = false;
            while REFUSAL_RESENDS
                .get(refusal.next_resend)
                .is_some_and(|&after| now >= refusal.first_sent + after)
            {
                refusal.next_resend += 1;
                due = true;
            }
            if due && now < refusal.until {
                refusal.last_sent = now;
                out.push(HostOutput::Send {
                    to: refusal.peer.clone(),
                    datagram: refusal.sealed.clone(),
                });
            }
        }
        self.refusals.retain(|r| r.until > now);
        self.msg1_rate.prune(now);
        self.verified_reads.retain(|_, w| !w.idle(now));
        self.stale.retain(|_, b| {
            b.cached.retain(|c| now < c.until);
            !b.cached.is_empty()
                || now.saturating_sub(b.window.start) < Duration::from_secs(1)
                || !b.verified.idle(now)
                || now.saturating_sub(b.unanswered.start) < Duration::from_secs(1)
        });
        self.expire_answered(now);
        out
    }

    fn expire_answered(&mut self, now: Duration) {
        while let Some(&(key, until)) = self.answered_order.front() {
            if now < until {
                break;
            }
            if self.answered.get(&key) == Some(&until) {
                self.answered.remove(&key);
            }
            self.answered_order.pop_front();
        }
    }

    fn allocate_session_id(&mut self) -> u32 {
        loop {
            let mut bytes = [0u8; 4];
            self.rng.fill(&mut bytes);
            let id = u32::from_le_bytes(bytes) | SESSION_ID_FLAG;
            if !self.sessions.contains_key(&id)
                && !self.refusals.iter().any(|r| r.session_id == id)
                && !self.refusal_contexts.iter().any(|c| c.session_id == id)
            {
                return id;
            }
        }
    }

    /// Checks the table's invariants. For tests and fuzzing.
    pub fn check_invariants(&self) {
        let mut mapped = 0;
        for (dev_id, device) in &self.devices {
            for id in device
                .live
                .as_ref()
                .map(|l| l.session_id)
                .into_iter()
                .chain(device.pending.as_ref().map(|p| p.session_id))
            {
                assert_eq!(self.sessions.get(&id), Some(dev_id), "session map");
                mapped += 1;
            }
            if let (Some(l), Some(p)) = (&device.live, &device.pending) {
                assert_ne!(l.session_id, p.session_id);
            }
        }
        assert_eq!(mapped, self.sessions.len(), "no stray session ids");
        assert!(self.pending_count() <= self.config.max_pending);
        for r in &self.refusals {
            assert!(!self.sessions.contains_key(&r.session_id));
        }
        for c in &self.refusal_contexts {
            assert!(!self.sessions.contains_key(&c.session_id));
            assert!(!self.refusals.iter().any(|r| r.session_id == c.session_id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v3::handshake::Initiator;
    use crate::v3::record::SessionKeys;
    use crate::v3::SeededRandom;
    use std::cell::RefCell;

    const HOST: Id16 = [0xB0; 16];
    const DEV: Id16 = [0xD0; 16];
    const K: Key32 = [0x42; 32];
    const ADDR: u32 = 1;

    #[derive(Default)]
    struct Creds {
        keys: HashMap<Id16, Key32>,
        timestamp: RefCell<u64>,
    }

    impl HostCredentials for Creds {
        fn key(&self, dev_id: &Id16) -> Option<Zeroizing<Key32>> {
            self.keys.get(dev_id).copied().map(Zeroizing::new)
        }
        fn last_committed_timestamp(&self, _: &Id16) -> u64 {
            *self.timestamp.borrow()
        }
        fn accept_template(&self, _: &Id16, _: &HelloPayload) -> Accept {
            Accept {
                host_name: "PC".into(),
                ..Default::default()
            }
        }
        fn slot_status(&self, dev_id: &Id16) -> SlotStatus {
            SlotStatus {
                held: vec![(*dev_id, wire::RecordState::Active)],
                tombstones: vec![],
            }
        }
    }

    fn setup() -> (HostSessions<u32>, Creds) {
        setup_with(CookieMode::UnderLoad)
    }

    /// With cookies `Off`, for the budgets beneath the cookie: what a flood
    /// from real addresses (which can answer a cookie) reaches.
    fn setup_with(cookies: CookieMode) -> (HostSessions<u32>, Creds) {
        let mut creds = Creds::default();
        creds.keys.insert(DEV, K);
        let mut config = HostConfig::new(HOST);
        config.cookies = cookies;
        (
            HostSessions::new(config, Box::new(SeededRandom::new(1)), T0, WALL),
            creds,
        )
    }

    fn hello(ts: u64) -> HelloPayload {
        HelloPayload {
            timestamp_us: ts,
            ..Default::default()
        }
    }

    /// Sends other than cookie replies.
    fn real_answers<A: Clone>(out: &[HostOutput<A>]) -> usize {
        sends(out).iter().filter(|d| !cookie::is_reply(d)).count()
    }

    fn sends<A: Clone>(out: &[HostOutput<A>]) -> Vec<Vec<u8>> {
        out.iter()
            .filter_map(|o| match o {
                HostOutput::Send { datagram, .. } => Some(datagram.clone()),
                _ => None,
            })
            .collect()
    }

    const T0: Duration = Duration::from_secs(100);
    /// The host's wall clock at T0, in µs. Test timestamps are far below it.
    const WALL: u64 = 1_762_000_000_000_000;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    /// Runs a handshake up to a confirm the host has seen. Returns the iPad's
    /// halves and the session id.
    fn confirming(
        host: &mut HostSessions<u32>,
        creds: &Creds,
        ts: u64,
        at: Duration,
    ) -> (Sealer, Opener, u32) {
        let mut ipad = Initiator::start(&K, &DEV, &HOST, ts as u32, &hello(ts)).unwrap();
        let msg2 = sends(&host.handle_datagram(at, &ADDR, ipad.msg1(), creds)).remove(0);
        let (reply, keys) = ipad.read_msg2(&msg2).unwrap();
        let Msg2Payload::Accept(accept) = reply else {
            panic!()
        };
        let (mut sealer, opener) = keys.unwrap().initiator(accept.session_id);
        let confirm = sealer.seal(wire::INNER_SESSION_CONFIRM, &[]).unwrap();
        let out = host.handle_datagram(at, &ADDR, &confirm, creds);
        assert!(matches!(out[..], [HostOutput::ConfirmRequested { .. }]));
        (sealer, opener, accept.session_id)
    }

    fn live(
        host: &mut HostSessions<u32>,
        creds: &Creds,
        ts: u64,
        at: Duration,
    ) -> (Sealer, Opener, u32) {
        let (sealer, opener, sid) = confirming(host, creds, ts, at);
        host.commit(at, &DEV, sid);
        host.ack(at, &DEV, sid, creds);
        (sealer, opener, sid)
    }

    #[test]
    fn end_follows_its_reason_and_live_peer_follows_the_newest_record() {
        let (mut host, creds) = setup();
        let (mut sealer, opener, sid) = live(&mut host, &creds, 10, T0);
        assert_eq!(host.live_peer(&DEV), Some(&ADDR));
        let ping = sealer
            .seal(crate::v2::PacketType::Ping as u8, &[0; 8])
            .unwrap();
        host.handle_datagram(T0 + ms(10), &2, &ping, &creds);
        assert_eq!(host.live_peer(&DEV), Some(&2), "moved by a newer record");

        let out = host.end(T0 + ms(20), &DEV, CloseReason::Liveness);
        let bye = sends(&out);
        assert_eq!(bye.len(), 1);
        let opened = opener.open(&bye[0]).unwrap();
        assert_eq!(
            (opened.inner_type, opened.body),
            (wire::INNER_BYE, vec![ByeReason::Error as u8])
        );
        assert!(out.contains(&HostOutput::Closed {
            dev_id: DEV,
            session_id: sid,
            reason: CloseReason::Liveness,
        }));
        assert_eq!(host.live_session(&DEV), None);
        assert_eq!(host.live_peer(&DEV), None);

        let (_, _, sid) = live(&mut host, &creds, 20, T0 + ms(30));
        let out = host.end(T0 + ms(40), &DEV, CloseReason::Superseded);
        assert!(sends(&out).is_empty(), "no BYE on supersede");
        assert!(out.contains(&HostOutput::Closed {
            dev_id: DEV,
            session_id: sid,
            reason: CloseReason::Superseded,
        }));
        host.check_invariants();
    }

    /// Only the host's own word ends the session a device is starting, too.
    #[test]
    fn a_session_that_runs_out_leaves_the_one_being_started() {
        for (reason, goes_on) in [
            (CloseReason::Liveness, true),
            (CloseReason::Expired, true),
            (CloseReason::Exhausted, true),
            (CloseReason::PeerBye, true),
            (CloseReason::Superseded, false),
            (CloseReason::Revoked, false),
            (CloseReason::Shutdown, false),
            (CloseReason::Host(ByeReason::Error), false),
        ] {
            let (mut host, creds) = setup();
            live(&mut host, &creds, 10, T0);
            let at = T0 + ms(10);
            let (_, _, sid) = confirming(&mut host, &creds, 20, at);
            let out = host.end(at, &DEV, reason);
            let cancelled = out
                .iter()
                .any(|o| matches!(o, HostOutput::ConfirmCancelled { .. }));
            assert_eq!(cancelled, !goes_on, "{reason:?}");
            host.commit(at, &DEV, sid);
            assert_eq!(
                host.live_session(&DEV),
                goes_on.then_some(sid),
                "{reason:?}"
            );
            host.check_invariants();
        }
    }

    #[test]
    fn decline_answers_a_confirm_once_and_ends_the_pending_session() {
        let (mut host, creds) = setup();
        let busy = || Declined {
            status: 1,
            reason: String::new(),
        };
        let (mut sealer, opener, sid) = confirming(&mut host, &creds, 10, T0);
        let hello = host.pending_hello(&DEV, sid).expect("pending");
        assert_eq!(hello.timestamp_us, 10);
        let out = host.decline(T0 + ms(10), &DEV, sid, busy());
        let sent = sends(&out);
        assert_eq!(sent.len(), 1);
        let opened = opener.open(&sent[0]).unwrap();
        assert_eq!(
            (opened.inner_type, opened.body),
            (wire::INNER_SESSION_DECLINED, vec![1, 0])
        );
        assert_eq!(host.pending_session(&DEV), None);
        assert_eq!(host.live_session(&DEV), None);
        // Late answers and retries change nothing.
        assert!(host.commit(T0 + ms(20), &DEV, sid).is_empty());
        assert!(host.decline(T0 + ms(20), &DEV, sid, busy()).is_empty());
        let retry = sealer.seal(wire::INNER_SESSION_CONFIRM, &[]).unwrap();
        assert!(host
            .handle_datagram(T0 + ms(30), &ADDR, &retry, &creds)
            .is_empty());
        host.check_invariants();
    }

    #[test]
    fn identical_message_1_gets_the_same_message_2_and_no_second_pending() {
        let (mut host, creds) = setup();
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        let first = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds));
        let pending = host.pending_session(&DEV).unwrap();
        let again = sends(&host.handle_datagram(T0 + ms(250), &ADDR, ipad.msg1(), &creds));
        assert_eq!(first, again);
        assert_eq!(host.pending_session(&DEV), Some(pending));
        host.check_invariants();
    }

    #[test]
    fn cached_message_2_is_resent_at_most_every_100_ms() {
        let (mut host, creds) = setup();
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        assert_eq!(
            sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds)).len(),
            1
        );
        let replies: usize = (1..=10)
            .map(|i| {
                sends(&host.handle_datagram(T0 + ms(10 * i), &ADDR, ipad.msg1(), &creds)).len()
            })
            .sum();
        assert_eq!(replies, 1, "only the copy at 100 ms is answered");
    }

    #[test]
    fn shell_bytes_never_make_a_new_message_1() {
        let (mut host, creds) = setup();
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        let msg2 = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds));
        let pending = host.pending_session(&DEV).unwrap();
        let mut renonced = ipad.msg1().to_vec();
        renonced[18] ^= 0xFF; // client_nonce, outside the authenticated part
        assert_eq!(
            sends(&host.handle_datagram(T0 + ms(200), &ADDR, &renonced, &creds)),
            msg2,
            "same message 1: the cached message 2"
        );
        assert_eq!(host.pending_session(&DEV), Some(pending));

        // Once timed out, a copy with changed shell bytes is still dropped.
        host.poll(T0 + Duration::from_secs(5));
        assert!(host.pending_session(&DEV).is_none());
        renonced[19] ^= 0x55;
        assert!(host
            .handle_datagram(T0 + Duration::from_secs(6), &ADDR, &renonced, &creds)
            .is_empty());
        assert!(host.pending_session(&DEV).is_none());
    }

    #[test]
    fn newer_message_1_replaces_the_pending_and_older_is_dropped() {
        let (mut host, creds) = setup();
        let a = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        let b = Initiator::start(&K, &DEV, &HOST, 2, &hello(20)).unwrap();
        host.handle_datagram(T0, &ADDR, a.msg1(), &creds);
        let first = host.pending_session(&DEV).unwrap();
        assert_eq!(
            sends(&host.handle_datagram(T0, &ADDR, b.msg1(), &creds)).len(),
            1
        );
        let second = host.pending_session(&DEV).unwrap();
        assert_ne!(first, second);
        // The first attempt's message 1 is remembered and dropped now.
        assert!(host.handle_datagram(T0, &ADDR, a.msg1(), &creds).is_empty());
        let c = Initiator::start(&K, &DEV, &HOST, 3, &hello(15)).unwrap();
        assert!(host.handle_datagram(T0, &ADDR, c.msg1(), &creds).is_empty());
        assert_eq!(host.pending_session(&DEV), Some(second));
    }

    #[test]
    fn a_newer_message_1_replaces_a_confirming_pending_and_cancels_its_decision() {
        let (mut host, creds) = setup();
        let (mut old_sealer, _, s) = live(&mut host, &creds, 10, T0);
        let (_, _, n) = confirming(&mut host, &creds, 20, T0 + ms(10));
        let newer = Initiator::start(&K, &DEV, &HOST, 3, &hello(30)).unwrap();
        let out = host.handle_datagram(T0 + ms(2100), &ADDR, newer.msg1(), &creds);
        assert!(out.contains(&HostOutput::ConfirmCancelled {
            dev_id: DEV,
            session_id: n
        }));
        assert_ne!(host.pending_session(&DEV), Some(n));
        // The late decision changes nothing: the live session survives.
        assert!(host.commit(T0 + ms(2500), &DEV, n).is_empty());
        assert_eq!(host.live_session(&DEV), Some(s));
        let report = old_sealer.seal(0x15, &[0; 36]).unwrap();
        assert!(matches!(
            host.handle_datagram(T0 + ms(2600), &ADDR, &report, &creds)[..],
            [HostOutput::Deliver { .. }]
        ));
        host.check_invariants();
    }

    #[test]
    fn a_confirming_pending_still_times_out_and_a_late_commit_does_nothing() {
        let (mut host, creds) = setup();
        let (mut old_sealer, _, s) = live(&mut host, &creds, 10, T0);
        let (_, _, n) = confirming(&mut host, &creds, 20, T0 + ms(10));
        let report = old_sealer.seal(0x15, &[0; 36]).unwrap();
        host.handle_datagram(T0 + Duration::from_secs(4), &ADDR, &report, &creds);
        let out = host.poll(T0 + ms(10) + Duration::from_secs(5));
        assert!(out.contains(&HostOutput::ConfirmCancelled {
            dev_id: DEV,
            session_id: n
        }));
        assert!(host.pending_session(&DEV).is_none());
        assert!(host.commit(T0 + Duration::from_secs(6), &DEV, n).is_empty());
        assert_eq!(host.live_session(&DEV), Some(s));
    }

    #[test]
    fn a_commit_after_the_deadline_but_before_poll_does_nothing() {
        let (mut host, creds) = setup();
        let (_, _, s) = live(&mut host, &creds, 10, T0);
        let (_, _, n) = confirming(&mut host, &creds, 20, T0);
        let out = host.commit(T0 + Duration::from_secs(5), &DEV, n);
        assert_eq!(
            out,
            vec![HostOutput::ConfirmCancelled {
                dev_id: DEV,
                session_id: n
            }]
        );
        assert_eq!(host.live_session(&DEV), Some(s));
    }

    #[test]
    fn a_prepared_refusal_survives_revoke_and_seals_once_after_retirement() {
        let (mut host, creds) = setup();
        let (mut sealer, opener, n) = confirming(&mut host, &creds, 20, T0);
        assert!(host.prepare_refusal(T0, &DEV, n));
        assert!(host.pending_session(&DEV).is_none(), "pending destroyed");
        // Step 1 of the invalidation procedure ends the dev_id's sessions.
        host.revoke(T0 + ms(1), &DEV);
        // Confirm retries meanwhile get nothing: no receive key, no reply.
        let retry = sealer.seal(wire::INNER_SESSION_CONFIRM, &[]).unwrap();
        assert!(host
            .handle_datagram(T0 + ms(50), &ADDR, &retry, &creds)
            .is_empty());
        let out = host.refuse(T0 + ms(300), &DEV, n, &creds);
        let sealed = sends(&out);
        assert_eq!(sealed.len(), 1);
        let opened = opener.open(&sealed[0]).unwrap();
        assert_eq!(opened.inner_type, wire::INNER_SESSION_REFUSED);
        // Sealed once: a second refuse finds no context, and retries get the
        // same bytes.
        assert!(host.refuse(T0 + ms(301), &DEV, n, &creds).is_empty());
        let retry = sealer.seal(wire::INNER_SESSION_CONFIRM, &[]).unwrap();
        assert_eq!(
            sends(&host.handle_datagram(T0 + ms(450), &ADDR, &retry, &creds)),
            sealed
        );
        host.check_invariants();
    }

    #[test]
    fn an_unused_refusal_context_expires() {
        let (mut host, creds) = setup();
        let (_, _, n) = confirming(&mut host, &creds, 20, T0);
        assert!(host.prepare_refusal(T0, &DEV, n));
        let out = host.poll(T0 + Duration::from_secs(5));
        assert!(out.contains(&HostOutput::ConfirmCancelled {
            dev_id: DEV,
            session_id: n
        }));
        assert!(host
            .refuse(T0 + Duration::from_secs(6), &DEV, n, &creds)
            .is_empty());
    }

    #[test]
    fn pending_times_out_after_5_s_and_its_message_1_is_dropped_for_30_s() {
        let (mut host, creds) = setup();
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds);
        host.poll(T0 + ms(4999));
        assert!(host.pending_session(&DEV).is_some());
        host.poll(T0 + Duration::from_secs(5));
        assert!(host.pending_session(&DEV).is_none());
        let late = T0 + Duration::from_secs(5) + ms(29_999);
        assert!(host
            .handle_datagram(late, &ADDR, ipad.msg1(), &creds)
            .is_empty());
        host.poll(T0 + Duration::from_secs(35));
        let later = T0 + Duration::from_secs(35);
        assert_eq!(
            sends(&host.handle_datagram(later, &ADDR, ipad.msg1(), &creds)).len(),
            1
        );
        host.check_invariants();
    }

    #[test]
    fn unknown_dev_id_and_bad_key_create_nothing() {
        let (mut host, creds) = setup();
        let other = Initiator::start(&K, &[0xEE; 16], &HOST, 1, &hello(10)).unwrap();
        assert!(host
            .handle_datagram(T0, &ADDR, other.msg1(), &creds)
            .is_empty());
        let wrong = Initiator::start(&[1; 32], &DEV, &HOST, 1, &hello(10)).unwrap();
        assert!(host
            .handle_datagram(T0, &ADDR, wrong.msg1(), &creds)
            .is_empty());
        assert_eq!(host.pending_count(), 0);
    }

    #[test]
    fn rate_limit_is_20_message_1s_per_second_per_address() {
        let (mut host, creds) = setup();
        let attempts: Vec<_> = (0..25)
            .map(|i| Initiator::start(&K, &DEV, &HOST, i, &hello(10 + u64::from(i))).unwrap())
            .collect();
        let answered = attempts
            .iter()
            .filter(|a| real_answers(&host.handle_datagram(T0, &ADDR, a.msg1(), &creds)) > 0)
            .count();
        assert_eq!(answered, 20);
        assert_eq!(host.cookie_replies(), 5, "the rest get a cookie reply");
        let other_addr = attempts[24].msg1();
        assert!(!host.handle_datagram(T0, &2, other_addr, &creds).is_empty());
        let next_second = T0 + Duration::from_secs(1);
        let fresh = Initiator::start(&K, &DEV, &HOST, 99, &hello(500)).unwrap();
        assert!(!host
            .handle_datagram(next_second, &ADDR, fresh.msg1(), &creds)
            .is_empty());
    }

    #[test]
    fn the_rate_limit_counts_per_ip_not_per_port() {
        let mut creds = Creds::default();
        creds.keys.insert(DEV, K);
        let mut host: HostSessions<SocketAddr> = HostSessions::new(
            HostConfig::new(HOST),
            Box::new(SeededRandom::new(2)),
            T0,
            WALL,
        );
        let answered = (0..25u16)
            .filter(|&i| {
                let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10 + u64::from(i))).unwrap();
                let from = SocketAddr::from(([10, 0, 0, 7], 40_000 + i));
                real_answers(&host.handle_datagram(T0, &from, ipad.msg1(), &creds)) > 0
            })
            .count();
        assert_eq!(answered, 20, "25 ports, one IP, one bucket");
        let mapped = SocketAddr::from((
            std::net::Ipv6Addr::from([0, 0, 0, 0, 0, 0xffff, 0x0a00, 7]),
            9,
        ));
        assert_eq!(mapped.rate_bucket(), IpAddr::from([10, 0, 0, 7]));
    }

    #[test]
    fn ipv6_peers_sharing_a_prefix_never_share_a_bucket() {
        use std::net::Ipv6Addr;
        let at = |segments: [u16; 8]| SocketAddr::from((Ipv6Addr::from(segments), 41_641));
        // Two Tailscale nodes, two link-local peers, two SLAAC hosts on one /64.
        for (a, b) in [
            (
                [0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0x1234, 0x0001],
                [0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0x5678, 0x0002],
            ),
            (
                [0xfe80, 0, 0, 0, 0x1, 0x2, 0x3, 0x4],
                [0xfe80, 0, 0, 0, 0x5, 0x6, 0x7, 0x8],
            ),
            (
                [0x2001, 0xdb8, 1, 2, 0xa, 0xb, 0xc, 0xd],
                [0x2001, 0xdb8, 1, 2, 0xe, 0xf, 0x1, 0x2],
            ),
        ] {
            assert_ne!(at(a).rate_bucket(), at(b).rate_bucket());
        }

        // And the limits act that way: a flood from one Tailscale node never
        // touches another node's budget.
        let mut creds = Creds::default();
        creds.keys.insert(DEV, K);
        let mut host: HostSessions<SocketAddr> = HostSessions::new(
            HostConfig::new(HOST),
            Box::new(SeededRandom::new(4)),
            T0,
            WALL,
        );
        let attacker = at([0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0x6666, 0x0001]);
        let ipad_addr = at([0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0x1234, 0x0001]);
        for i in 0..30u64 {
            let forged = Initiator::start(&[9; 32], &DEV, &HOST, 1, &hello(i)).unwrap();
            host.handle_datagram(T0, &attacker, forged.msg1(), &creds);
        }
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        assert!(!host
            .handle_datagram(T0, &ipad_addr, ipad.msg1(), &creds)
            .is_empty());
    }

    #[test]
    fn pending_sessions_are_capped_host_wide() {
        let (mut host, mut creds) = setup();
        for i in 0..20u8 {
            creds.keys.insert([i; 16], K);
        }
        for i in 0..20u8 {
            let ipad = Initiator::start(&K, &[i; 16], &HOST, 1, &hello(10)).unwrap();
            host.handle_datagram(T0, &u32::from(i), ipad.msg1(), &creds);
        }
        assert_eq!(host.pending_count(), 16);
        host.check_invariants();
    }

    #[test]
    fn a_timestamp_not_newer_than_the_committed_one_gets_stale_and_no_pending() {
        let (mut host, creds) = setup();
        *creds.timestamp.borrow_mut() = 1000;
        let mut ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(1000)).unwrap();
        let out = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds));
        assert_eq!(out.len(), 1);
        assert!(host.pending_session(&DEV).is_none());
        let (reply, keys) = ipad.read_msg2(&out[0]).unwrap();
        assert_eq!(
            reply,
            Msg2Payload::Stale {
                stored_timestamp_us: 1000
            }
        );
        assert!(keys.is_none());
    }

    #[test]
    fn stale_answers_are_capped_at_5_per_second_per_dev_id_and_replays_reuse_the_cache() {
        let (mut host, creds) = setup();
        *creds.timestamp.borrow_mut() = 1000;
        let answered = (0..10u32)
            .filter(|&i| {
                let ipad =
                    Initiator::start(&K, &DEV, &HOST, i, &hello(500 + u64::from(i))).unwrap();
                real_answers(&host.handle_datagram(T0, &(100 + i), ipad.msg1(), &creds)) > 0
            })
            .count();
        assert_eq!(answered, 5);
        assert_eq!(host.cookie_replies(), 5, "the rest get a cookie reply");

        let replayed = Initiator::start(&K, &DEV, &HOST, 1, &hello(900)).unwrap();
        let later = T0 + Duration::from_secs(2);
        let first = sends(&host.handle_datagram(later, &7, replayed.msg1(), &creds));
        let out = host.handle_datagram(later, &8, replayed.msg1(), &creds);
        let msg1 = with_cookie(
            &only_cookie_reply(&out, 8, replayed.msg1()),
            replayed.msg1(),
        );
        let again = sends(&host.handle_datagram(later, &8, &msg1, &creds));
        assert_eq!(first.len(), 1);
        assert_eq!(first, again, "the cached answer, not a new handshake");
    }

    #[test]
    fn a_timestamp_at_or_beyond_the_bound_is_dropped() {
        let (mut host, creds) = setup();
        for ts in [MAX_TIMESTAMP_US, MAX_TIMESTAMP_US + 1, u64::MAX] {
            let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(ts)).unwrap();
            assert!(host
                .handle_datagram(T0, &ADDR, ipad.msg1(), &creds)
                .is_empty());
            assert!(host.pending_session(&DEV).is_none());
        }
        let ipad = Initiator::start(&K, &DEV, &HOST, 2, &hello(MAX_TIMESTAMP_US - 1)).unwrap();
        assert_eq!(
            sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds)).len(),
            1
        );
    }

    #[test]
    fn records_under_a_pending_session_other_than_confirm_are_dropped() {
        let (mut host, creds) = setup();
        let mut ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        let msg2 = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds)).remove(0);
        let (reply, keys) = ipad.read_msg2(&msg2).unwrap();
        let Msg2Payload::Accept(accept) = reply else {
            panic!()
        };
        let (mut sealer, _) = keys.unwrap().initiator(accept.session_id);
        let input = sealer.seal(0x20, &[0; 30]).unwrap();
        assert!(host.handle_datagram(T0, &ADDR, &input, &creds).is_empty());
        let confirm = sealer.seal(wire::INNER_SESSION_CONFIRM, &[]).unwrap();
        let out = host.handle_datagram(T0, &ADDR, &confirm, &creds);
        assert_eq!(
            out,
            vec![HostOutput::ConfirmRequested {
                dev_id: DEV,
                session_id: accept.session_id
            }]
        );
        // A second confirm while the caller decides changes nothing.
        let confirm = sealer.seal(wire::INNER_SESSION_CONFIRM, &[]).unwrap();
        assert!(host.handle_datagram(T0, &ADDR, &confirm, &creds).is_empty());
        // Nor does an unknown session id.
        let mut unknown = confirm.clone();
        unknown[8] ^= 1;
        assert!(host.handle_datagram(T0, &ADDR, &unknown, &creds).is_empty());
    }

    #[test]
    fn the_receive_direction_at_its_limit_ends_the_session_but_a_forged_counter_does_not() {
        let (mut host, creds) = setup();
        let (mut sealer, _, sid) = live(&mut host, &creds, 10, T0);
        sealer.skip_to(MAX_RECORDS_PER_DIRECTION - 1);
        let last = sealer.seal(0x15, &[0; 36]).unwrap();
        let mut forged = last.clone();
        *forged.last_mut().unwrap() ^= 1;
        host.handle_datagram(T0 + ms(10), &ADDR, &forged, &creds);
        assert!(
            host.poll(T0 + ms(20)).is_empty(),
            "an unauthenticated counter changes nothing"
        );
        assert_eq!(host.live_session(&DEV), Some(sid));
        host.handle_datagram(T0 + ms(30), &ADDR, &last, &creds);
        let out = host.poll(T0 + ms(40));
        assert!(out.contains(&HostOutput::Closed {
            dev_id: DEV,
            session_id: sid,
            reason: CloseReason::Exhausted
        }));
    }

    #[test]
    fn a_delayed_older_record_never_moves_the_peer_back() {
        let (mut host, creds) = setup();
        let (mut sealer, _, _) = live(&mut host, &creds, 10, T0);
        let older = sealer.seal(0x15, &[0; 36]).unwrap();
        let newer = sealer.seal(0x15, &[0; 36]).unwrap();
        host.handle_datagram(T0 + ms(10), &2, &newer, &creds);
        assert_eq!(host.seal(T0 + ms(11), &DEV, 1, &[]).unwrap().0, 2, "roamed");
        host.handle_datagram(T0 + ms(20), &1, &older, &creds);
        assert_eq!(
            host.seal(T0 + ms(21), &DEV, 1, &[]).unwrap().0,
            2,
            "not moved back"
        );
    }

    #[test]
    fn debug_never_prints_a_delivered_body() {
        let output: HostOutput<u32> = HostOutput::Deliver {
            dev_id: DEV,
            session_id: 1,
            counter: 2,
            inner_type: 0x20,
            body: b"typed secret".to_vec(),
        };
        let text = format!("{output:?}");
        assert!(text.contains("body_len: 12"), "{text}");
        assert!(!text.contains("116, 121, 112"), "{text}");
        let _ = SessionKeys::from_raw([0; 32], [1; 32]);
    }

    /// A handshake up to message 2; returns the iPad's sealer and opener.
    fn accepted(
        host: &mut HostSessions<u32>,
        creds: &Creds,
        ts: u64,
        from: u32,
    ) -> (Sealer, Opener, u32) {
        let mut ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(ts)).unwrap();
        let msg2 = sends(&host.handle_datagram(T0, &from, ipad.msg1(), creds)).remove(0);
        let (reply, keys) = ipad.read_msg2(&msg2).unwrap();
        let Msg2Payload::Accept(accept) = reply else {
            panic!()
        };
        let (sealer, opener) = keys.unwrap().initiator(accept.session_id);
        (sealer, opener, accept.session_id)
    }

    fn sends_to(out: &[HostOutput<u32>]) -> Vec<u32> {
        out.iter()
            .filter_map(|o| match o {
                HostOutput::Send { to, .. } => Some(*to),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_refusal_goes_to_the_address_that_confirmed_not_one_that_sent_other_records() {
        let (mut host, creds) = setup();
        let (mut sealer, _, sid) = accepted(&mut host, &creds, 10, 1);
        let confirm = sealer.seal(wire::INNER_SESSION_CONFIRM, &[]).unwrap();
        let other = sealer.seal(0x15, &[0; 36]).unwrap(); // higher counter
        host.handle_datagram(T0, &2, &other, &creds);
        host.handle_datagram(T0, &1, &confirm, &creds);
        assert!(host.prepare_refusal(T0, &DEV, sid));
        let out = host.refuse(T0 + ms(10), &DEV, sid, &creds);
        assert_eq!(sends_to(&out), vec![1]);
    }

    #[test]
    fn during_a_delayed_decision_the_refusal_follows_the_newest_confirm() {
        let (mut host, creds) = setup();
        let (mut sealer, _, sid) = accepted(&mut host, &creds, 10, 1);
        let first = sealer.seal(wire::INNER_SESSION_CONFIRM, &[]).unwrap();
        host.handle_datagram(T0, &1, &first, &creds);
        // The iPad moves while the decision is pending and retries from there.
        let retry = sealer.seal(wire::INNER_SESSION_CONFIRM, &[]).unwrap();
        host.handle_datagram(T0 + ms(100), &3, &retry, &creds);
        // A delayed copy of the first confirm doesn't move it back.
        host.handle_datagram(T0 + ms(150), &1, &first, &creds);
        let out = host.refuse(T0 + ms(800), &DEV, sid, &creds);
        assert_eq!(sends_to(&out), vec![3]);
    }

    #[test]
    fn message_2_resends_are_budgeted_per_source() {
        let (mut host, creds) = setup();
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        assert_eq!(
            sends(&host.handle_datagram(T0, &1, ipad.msg1(), &creds)).len(),
            1
        );
        // A spoofed replay of that message 1 from elsewhere gets only a
        // cookie reply...
        let out = host.handle_datagram(T0 + ms(120), &9, ipad.msg1(), &creds);
        let reply = only_cookie_reply(&out, 9, ipad.msg1());
        // ...and with the cookie (which needs K), its own allowance.
        let msg1 = with_cookie(&reply, ipad.msg1());
        assert_eq!(
            sends_to(&host.handle_datagram(T0 + ms(120), &9, &msg1, &creds)),
            vec![9]
        );
        assert!(host
            .handle_datagram(T0 + ms(130), &9, &msg1, &creds)
            .is_empty());
        // ...never uses up the iPad's own resend.
        assert_eq!(
            sends_to(&host.handle_datagram(T0 + ms(150), &1, ipad.msg1(), &creds)),
            vec![1]
        );
    }

    #[test]
    fn a_committed_timestamp_at_the_ceiling_means_pair_again() {
        let (mut host, creds) = setup();
        *creds.timestamp.borrow_mut() = MAX_TIMESTAMP_US - 1;
        for ts in [1, MAX_TIMESTAMP_US - 1] {
            let mut ipad = Initiator::start(&K, &DEV, &HOST, ts as u32, &hello(ts)).unwrap();
            let out = sends(&host.handle_datagram(T0, &(ts as u32), ipad.msg1(), &creds));
            assert_eq!(out.len(), 1);
            assert_eq!(ipad.read_msg2(&out[0]).unwrap().0, Msg2Payload::PairAgain);
            assert!(host.pending_session(&DEV).is_none());
        }
    }

    #[test]
    fn a_timestamp_too_far_ahead_of_the_wall_clock_gets_too_new() {
        let (mut host, creds) = setup();
        let wall = 1_762_000_000_000_000u64;
        host.set_wall_clock(T0, wall);
        let day = 24 * 60 * 60 * 1_000_000u64;
        let mut ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(wall + 2 * day)).unwrap();
        let out = sends(&host.handle_datagram(T0 + ms(1000), &ADDR, ipad.msg1(), &creds));
        assert_eq!(
            ipad.read_msg2(&out[0]).unwrap().0,
            Msg2Payload::TooNew {
                limit_us: wall + 1_000_000 + day
            }
        );
        assert!(host.pending_session(&DEV).is_none());
        let ipad = Initiator::start(&K, &DEV, &HOST, 2, &hello(wall + day / 2)).unwrap();
        host.handle_datagram(T0 + ms(1000), &ADDR, ipad.msg1(), &creds);
        assert!(host.pending_session(&DEV).is_some(), "within the bound");
    }

    #[test]
    fn cached_answers_go_to_other_addresses_only_with_a_cookie() {
        let (mut host, creds) = setup();
        *creds.timestamp.borrow_mut() = 1000;
        let old = Initiator::start(&K, &DEV, &HOST, 1, &hello(500)).unwrap();
        let answer = sends(&host.handle_datagram(T0, &1, old.msg1(), &creds));
        assert_eq!(answer.len(), 1);
        // Replays of it from 200 other sources within a second: cookie
        // replies only, so none of them uses an answer budget.
        for source in 100..300u32 {
            let out = host.handle_datagram(T0 + ms(10), &source, old.msg1(), &creds);
            only_cookie_reply(&out, source, old.msg1());
        }
        // Another address with the cookie (the iPad, moved) gets the cached
        // answer, without another handshake.
        let dh = host.handshakes_performed();
        let out = host.handle_datagram(T0 + ms(15), &2, old.msg1(), &creds);
        let msg1 = with_cookie(&only_cookie_reply(&out, 2, old.msg1()), old.msg1());
        assert_eq!(
            sends(&host.handle_datagram(T0 + ms(15), &2, &msg1, &creds)),
            answer
        );
        assert_eq!(host.handshakes_performed(), dh);
        // The source that sent it first keeps its own allowance.
        assert_eq!(
            sends(&host.handle_datagram(T0 + ms(150), &1, old.msg1(), &creds)),
            answer
        );
        // And the iPad's own new stale attempt is still answered.
        let fresh = Initiator::start(&K, &DEV, &HOST, 2, &hello(600)).unwrap();
        assert_eq!(
            sends(&host.handle_datagram(T0 + ms(20), &1, fresh.msg1(), &creds)).len(),
            1
        );
    }

    #[test]
    fn cached_message_2_goes_to_a_bounded_number_of_sources() {
        let (mut host, creds) = setup();
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        host.handle_datagram(T0, &1, ipad.msg1(), &creds);
        // Without a cookie, other sources get no message 2 at all.
        for source in 100..300u32 {
            let out = host.handle_datagram(T0 + ms(10), &source, ipad.msg1(), &creds);
            only_cookie_reply(&out, source, ipad.msg1());
        }
        // With one (only the holder of DEV's key can have it), at most 16
        // addresses.
        let replies: usize = (100..300u32)
            .map(|source| {
                let out = host.handle_datagram(T0 + ms(10), &source, ipad.msg1(), &creds);
                let msg1 = with_cookie(&only_cookie_reply(&out, source, ipad.msg1()), ipad.msg1());
                sends(&host.handle_datagram(T0 + ms(10), &source, &msg1, &creds)).len()
            })
            .sum();
        assert_eq!(
            replies, MAX_MSG2_SOURCES,
            "the 15 other slots of 16, plus one shared overflow reply per 100 ms"
        );
        assert_eq!(
            sends(&host.handle_datagram(T0 + ms(150), &1, ipad.msg1(), &creds)).len(),
            1,
            "a source already seen keeps its allowance"
        );
    }

    #[test]
    fn unknown_dev_ids_are_never_charged() {
        let (mut host, creds) = setup_with(CookieMode::Off);
        for source in 0..2000u32 {
            let junk = Initiator::start(&K, &[0xEE; 16], &HOST, 1, &hello(1)).unwrap();
            host.handle_datagram(T0, &(10_000 + source), junk.msg1(), &creds);
        }
        assert!(host.msg1_rate.windows.is_empty());
        assert_eq!(host.handshakes_performed(), 0);
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        assert_eq!(
            sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds)).len(),
            1
        );
    }

    #[test]
    fn a_full_rate_table_never_resets_a_sources_count() {
        let (_, creds) = setup();
        // Only the per-source table decides here.
        let mut config = HostConfig::new(HOST);
        config.dh_per_second = u32::MAX;
        config.cookies = CookieMode::Off;
        let mut host: HostSessions<u32> =
            HostSessions::new(config, Box::new(SeededRandom::new(5)), T0, WALL);
        let forged = |i: u64| Initiator::start(&[7; 32], &DEV, &HOST, 1, &hello(i)).unwrap();
        // Source 1 uses its whole second.
        for i in 0..20 {
            host.handle_datagram(T0, &1, forged(i).msg1(), &creds);
        }
        // 1,100 other sources fill the table past its size.
        for source in 0..1100u32 {
            host.handle_datagram(T0 + ms(1), &(1000 + source), forged(5).msg1(), &creds);
        }
        // Source 1 is still at its limit: nothing evicted its window, so its
        // next message 1 isn't even read.
        let before = host.msg1_reads();
        host.handle_datagram(T0 + ms(2), &1, forged(99).msg1(), &creds);
        assert_eq!(host.msg1_reads(), before);
    }

    #[test]
    fn the_live_sessions_own_address_has_a_reserved_budget() {
        let (mut host, creds) = setup_with(CookieMode::Off);
        live(&mut host, &creds, 10, T0);
        // Flood: forged message 1s for this dev_id from 2,000 sources use up
        // the shared budgets.
        for source in 0..2000u32 {
            let forged =
                Initiator::start(&[7; 32], &DEV, &HOST, 1, &hello(u64::from(source))).unwrap();
            host.handle_datagram(T0 + ms(5), &(5000 + source), forged.msg1(), &creds);
        }
        // The iPad reconnecting from its live address still gets through.
        let ipad = Initiator::start(&K, &DEV, &HOST, 2, &hello(20)).unwrap();
        assert_eq!(
            sends(&host.handle_datagram(T0 + ms(6), &ADDR, ipad.msg1(), &creds)).len(),
            1
        );
    }

    #[test]
    fn a_replay_whose_cached_answer_was_evicted_costs_no_crypto_without_a_cookie() {
        let (mut host, creds) = setup();
        *creds.timestamp.borrow_mut() = 1000;
        let old: Vec<_> = (0..12u64)
            .map(|i| Initiator::start(&K, &DEV, &HOST, i as u32, &hello(100 + i)).unwrap())
            .collect();
        // Twelve stale attempts, answered 5 per second: the first 4 fall out
        // of the 8-entry cache.
        for (i, attempt) in old.iter().enumerate() {
            let at = T0 + Duration::from_secs(i as u64 / 5);
            assert_eq!(
                sends(&host.handle_datagram(at, &1, attempt.msg1(), &creds)).len(),
                1
            );
        }
        let (before, reads) = (host.handshakes_performed(), host.msg1_reads());
        let at = T0 + Duration::from_secs(3);
        let replay = host.handle_datagram(at, &1, old[0].msg1(), &creds);
        let reply = only_cookie_reply(&replay, 1, old[0].msg1());
        assert_eq!(host.handshakes_performed(), before, "no Diffie-Hellman");
        assert_eq!(host.msg1_reads(), reads, "no read");
        // With its cookie (only the key holder can have it), it's read and
        // answered again on its address's own lane.
        let msg1 = with_cookie(&reply, old[0].msg1());
        assert_eq!(
            real_answers(&host.handle_datagram(at, &1, &msg1, &creds)),
            1
        );
        assert_eq!(host.handshakes_performed(), before + 1);
    }

    #[test]
    fn a_sealed_refusal_is_resent_on_its_schedule_without_any_retry() {
        let (mut host, creds) = setup();
        let (_, opener, sid) = confirming(&mut host, &creds, 20, T0);
        assert!(host.prepare_refusal(T0, &DEV, sid));
        let first = sends(&host.refuse(T0, &DEV, sid, &creds));
        assert_eq!(first.len(), 1);
        let mut copies = Vec::new();
        for step in 1..=60u64 {
            let out = host.poll(T0 + ms(step * 100));
            for o in out {
                if let HostOutput::Send { to, datagram } = o {
                    assert_eq!(to, ADDR);
                    assert_eq!(datagram, first[0], "the same bytes");
                    copies.push(step * 100);
                }
            }
        }
        assert_eq!(copies, vec![100, 300, 700, 1500, 3100]);
        assert!(opener.open(&first[0]).is_ok());
    }

    #[test]
    fn forged_message_1s_never_use_the_host_wide_handshake_budget() {
        let (mut host, creds) = setup_with(CookieMode::Off);
        // Forged message 1s for a known dev_id from 100 sources at their
        // full per-source rate, for 10 s.
        let forged: Vec<Vec<u8>> = (0..2000u64)
            .map(|i| {
                Initiator::start(&[7; 32], &DEV, &HOST, 1, &hello(i))
                    .unwrap()
                    .msg1()
                    .to_vec()
            })
            .collect();
        for second in 0..10u64 {
            for source in 0..100u32 {
                for i in 0..20usize {
                    let msg1 = &forged[source as usize * 20 + i];
                    host.handle_datagram(
                        T0 + Duration::from_secs(second),
                        &(5000 + source),
                        msg1,
                        &creds,
                    );
                }
            }
        }
        assert_eq!(
            host.msg1_reads(),
            20_000,
            "all read: the per-source limits allow it"
        );
        assert_eq!(host.handshakes_performed(), 0, "none authenticated");
        // A fresh connect in the middle of it is answered.
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        let at = T0 + Duration::from_secs(9);
        assert_eq!(
            sends(&host.handle_datagram(at, &ADDR, ipad.msg1(), &creds)).len(),
            1
        );
    }

    #[test]
    fn authenticated_handshakes_are_capped_host_wide() {
        let (mut host, mut creds) = setup();
        let ids: Vec<Id16> = (0..300u16)
            .map(|i| {
                let mut id = [0u8; 16];
                id[..2].copy_from_slice(&i.to_le_bytes());
                id
            })
            .collect();
        for id in &ids {
            creds.keys.insert(*id, K);
        }
        let mut config = HostConfig::new(HOST);
        config.max_pending = 1000;
        config.cookies = CookieMode::Off;
        let mut host2: HostSessions<u32> =
            HostSessions::new(config, Box::new(SeededRandom::new(9)), T0, WALL);
        for (i, id) in ids.iter().enumerate() {
            let ipad = Initiator::start(&K, id, &HOST, 1, &hello(10)).unwrap();
            host2.handle_datagram(T0, &(i as u32), ipad.msg1(), &creds);
        }
        assert_eq!(host2.handshakes_performed(), 200);
        let _ = &mut host;
    }

    #[test]
    fn spoofing_the_live_address_below_its_cap_never_drains_its_reserved_budget() {
        let (mut host, creds) = setup_with(CookieMode::Off);
        live(&mut host, &creds, 10, T0);
        // Forged message 1s for this dev_id from the live address itself.
        for i in 0..1500u64 {
            let forged = Initiator::start(&[7; 32], &DEV, &HOST, 1, &hello(100 + i)).unwrap();
            host.handle_datagram(T0 + ms(5), &ADDR, forged.msg1(), &creds);
        }
        let ipad = Initiator::start(&K, &DEV, &HOST, 2, &hello(20)).unwrap();
        assert_eq!(
            sends(&host.handle_datagram(T0 + ms(6), &ADDR, ipad.msg1(), &creds)).len(),
            1
        );
    }

    #[test]
    fn the_too_new_limit_counts_from_the_committed_timestamp_too() {
        let (mut host, creds) = setup();
        let day = 24 * 60 * 60 * 1_000_000u64;
        // Committed 3 days ahead of the host's clock (a clock set back, or a
        // restart with a persisted value).
        *creds.timestamp.borrow_mut() = WALL + 3 * day;
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(WALL + 3 * day + 5)).unwrap();
        host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds);
        assert!(
            host.pending_session(&DEV).is_some(),
            "within committed + 24 h"
        );
    }

    #[test]
    fn no_answered_message_1_is_forgotten_within_30_s() {
        let (mut host, mut creds) = setup();
        *creds.timestamp.borrow_mut() = 1_000_000;
        // 28 credentials, each answered Stale 5 times a second for 30 s.
        let ids: Vec<Id16> = (0..28u8).map(|i| [0x80 | i; 16]).collect();
        for id in &ids {
            creds.keys.insert(*id, K);
        }
        let mut first = None;
        for tick in 0..150u64 {
            let at = T0 + ms(tick * 200);
            for (n, id) in ids.iter().enumerate() {
                let ipad = Initiator::start(&K, id, &HOST, 1, &hello(1 + tick)).unwrap();
                if first.is_none() {
                    first = Some(ipad.msg1().to_vec());
                }
                host.handle_datagram(at, &(100 + n as u32), ipad.msg1(), &creds);
            }
            host.poll(at);
        }
        // The very first one, replayed just before 30 s, is still recognised.
        let reads = host.msg1_reads();
        let out = host.handle_datagram(T0 + ms(29_900), &999, &first.unwrap(), &creds);
        assert_eq!(real_answers(&out), 0, "at most a cookie reply");
        assert_eq!(host.msg1_reads(), reads);
    }

    /// A new authenticated `Stale` message 1 for `id` from `source`, through
    /// the cookie if the host asks for one, as the iPad does. The answers it
    /// got, and the message 1.
    fn stale_attempt(
        host: &mut HostSessions<u32>,
        creds: &Creds,
        at: Duration,
        source: u32,
        id: &Id16,
        ts: u64,
    ) -> (usize, Vec<u8>) {
        let ipad = Initiator::start(&K, id, &HOST, 1, &hello(ts)).unwrap();
        let mut out = host.handle_datagram(at, &source, ipad.msg1(), creds);
        if let [HostOutput::Send { datagram, .. }] = &out[..] {
            if cookie::is_reply(datagram) {
                let reply = cookie::CookieReply::parse(datagram).unwrap();
                let digest = cookie::msg1_digest(ipad.msg1());
                let value = cookie::open(&cookie::session_key(&K, id), &reply, &digest).unwrap();
                let msg1 = cookie::attach(ipad.msg1(), &value);
                out = host.handle_datagram(at, &source, &msg1, creds);
            }
        }
        (real_answers(&out), ipad.msg1().to_vec())
    }

    /// Floods `devices` distinct authenticated `Stale` message 1s per
    /// device, 15 every 200 ms (75/s, past every budget), from 6 addresses
    /// in turn (more than the per-address cookie lanes), for `ticks` ×
    /// 200 ms. One the host asks a cookie for comes back with it, as the
    /// iPad's would, so the cookie lanes and the unanswered memory fill too. Returns the answers per device, the largest table
    /// size seen and the last message 1 that got an answer.
    fn flood_remembered(
        host: &mut HostSessions<u32>,
        creds: &Creds,
        ids: &[Id16],
        ticks: u64,
    ) -> (Vec<usize>, usize, Vec<u8>) {
        let mut answers = vec![0; ids.len()];
        let mut largest = 0;
        let mut last = Vec::new();
        let mut source = 1000u32;
        let mut ts = 1u64;
        for tick in 0..ticks {
            let at = T0 + ms(tick * 200);
            for (n, id) in ids.iter().enumerate() {
                for _ in 0..15 {
                    ts += 1;
                    source = 1000 + (source + 1 - 1000) % 6;
                    let (sent, msg1) = stale_attempt(host, creds, at, source, id, ts);
                    if sent > 0 {
                        last = msg1;
                    }
                    answers[n] += sent;
                    largest = largest.max(host.answered.len());
                    assert!(host.answered.len() <= host.answered_capacity);
                }
            }
            host.poll(at);
        }
        (answers, largest, last)
    }

    #[test]
    fn the_remembered_table_fits_every_credential_at_full_rate() {
        let mut config = HostConfig::new(HOST);
        config.max_credentials = 4;
        config.cookies = CookieMode::Off;
        let mut host = HostSessions::new(config, Box::new(SeededRandom::new(1)), T0, WALL);
        let mut creds = Creds::default();
        *creds.timestamp.borrow_mut() = u64::from(u32::MAX);
        let ids: Vec<Id16> = (0..4u8).map(|i| [0x80 | i; 16]).collect();
        for id in &ids {
            creds.keys.insert(*id, K);
        }
        // 4 × ((2 + 4) × 5 + 5) × (30 + 1): the Stale budget, four address
        // lanes and their shared one, and the unanswered memory.
        assert_eq!(host.answered_capacity, 4340);
        let (answers, largest, _) = flood_remembered(&mut host, &creds, &ids, 155);
        // The table never filled: every device got all its answer lanes in
        // every second, (5 + 4 × 5 + 5) × 31. (Under this load every message
        // 1 comes with its cookie, so the shared budget's 5 go unused.)
        for a in answers {
            assert_eq!(a, 30 * 31);
        }
        // Windows aligned on whole seconds reach 30 of the 31 the bound
        // allows for, with every lane and the unanswered memory full.
        assert_eq!(largest, 4 * 35 * 30);
    }

    #[test]
    fn more_dev_ids_than_the_cap_are_refused_without_evicting() {
        let mut config = HostConfig::new(HOST);
        config.max_credentials = 1;
        let mut host = HostSessions::new(config, Box::new(SeededRandom::new(1)), T0, WALL);
        let mut creds = Creds::default();
        *creds.timestamp.borrow_mut() = u64::from(u32::MAX);
        let ids: Vec<Id16> = (0..3u8).map(|i| [0x80 | i; 16]).collect();
        for id in &ids {
            creds.keys.insert(*id, K);
        }
        let (answers, largest, last) = flood_remembered(&mut host, &creds, &ids, 100);
        assert_eq!(largest, host.answered_capacity);
        assert!(
            answers.iter().sum::<usize>() < 3 * 30 * 20,
            "some answers refused"
        );
        // Full (it fills well before anything expires), and a new message 1,
        // even through its cookie, gets no answer.
        let at = T0 + ms(100 * 200);
        assert_eq!(host.answered.len(), host.answered_capacity);
        let (sent, _) = stale_attempt(&mut host, &creds, at, 7, &ids[2], 2);
        assert_eq!(sent, 0);
        // Nothing unexpired was evicted to make room: the last answered one,
        // with a valid cookie, is still recognised (its cached answer, if
        // any), with no read.
        let out = host.handle_datagram(at, &8, &last, &creds);
        let msg1 = match &out[..] {
            [HostOutput::Send { datagram, .. }] if cookie::is_reply(datagram) => {
                let reply = cookie::CookieReply::parse(datagram).unwrap();
                let digest = cookie::msg1_digest(&last);
                let id = ids
                    .iter()
                    .find_map(|id| cookie::open(&cookie::session_key(&K, id), &reply, &digest))
                    .unwrap();
                cookie::attach(&last, &id)
            }
            _ => last.clone(),
        };
        let reads = host.msg1_reads();
        host.handle_datagram(at, &8, &msg1, &creds);
        assert_eq!(host.msg1_reads(), reads);
    }

    #[test]
    fn a_re_answered_message_1_still_expires() {
        let (mut host, creds) = setup();
        *creds.timestamp.borrow_mut() = 1000;
        let old = Initiator::start(&K, &DEV, &HOST, 1, &hello(500)).unwrap();
        host.handle_datagram(T0, &1, old.msg1(), &creds);
        // Just after it expires, before any poll prunes it: answered again.
        let again = T0 + Duration::from_secs(30) + ms(1);
        assert_eq!(
            sends(&host.handle_datagram(again, &1, old.msg1(), &creds)).len(),
            1
        );
        host.poll(T0 + Duration::from_secs(61));
        assert!(host.answered.is_empty(), "the second entry expired too");
        assert!(host.answered_order.is_empty());
    }

    #[test]
    fn every_source_has_its_own_message_2_resend_allowance() {
        let (mut host, creds) = setup();
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        // A copy raced in from another source creates the pending session;
        // the iPad's own copy follows, and gets message 2 through a cookie.
        host.handle_datagram(T0, &77, ipad.msg1(), &creds);
        let out = host.handle_datagram(T0 + ms(5), &ADDR, ipad.msg1(), &creds);
        let msg1 = with_cookie(&only_cookie_reply(&out, ADDR, ipad.msg1()), ipad.msg1());
        let out = sends(&host.handle_datagram(T0 + ms(5), &ADDR, &msg1, &creds));
        assert_eq!(out.len(), 1);
        assert_eq!(wire::classify(&out[0]), V3Kind::Handshake2);
        // Replays from 200 more sources get only cookie replies...
        for source in 100..300u32 {
            let out = host.handle_datagram(T0 + ms(10), &source, ipad.msg1(), &creds);
            only_cookie_reply(&out, source, ipad.msg1());
        }
        // ...and never take the iPad's own allowance.
        assert!(host
            .handle_datagram(T0 + ms(30), &ADDR, &msg1, &creds)
            .is_empty());
        assert_eq!(
            sends(&host.handle_datagram(T0 + ms(120), &ADDR, &msg1, &creds)).len(),
            1
        );
    }

    /// Message 1 with the cookie the host's reply to it carries, from the
    /// iPad's side: what [`crate::v3::client::Client`] does.
    fn with_cookie(reply: &[u8], msg1: &[u8]) -> Vec<u8> {
        let parsed = cookie::CookieReply::parse(reply).expect("a cookie reply");
        let key = cookie::session_key(&K, &DEV);
        let value = cookie::open(&key, &parsed, &cookie::msg1_digest(msg1)).expect("opens");
        cookie::attach(msg1, &value)
    }

    fn only_cookie_reply(out: &[HostOutput<u32>], to: u32, msg1: &[u8]) -> Vec<u8> {
        match out {
            [HostOutput::Send { to: at, datagram }] => {
                assert_eq!(*at, to);
                assert!(cookie::is_reply(datagram), "a cookie reply");
                assert!(datagram.len() < msg1.len(), "smaller than message 1");
                datagram.clone()
            }
            other => panic!("expected one cookie reply, got {} outputs", other.len()),
        }
    }

    #[test]
    fn under_load_a_message_1_without_a_cookie_gets_only_a_cookie_reply() {
        let (mut host, creds) = setup_with(CookieMode::Always);
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        let out = host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds);
        let reply = only_cookie_reply(&out, ADDR, ipad.msg1());
        assert_eq!(host.msg1_reads(), 0, "no Noise read");
        assert_eq!(host.handshakes_performed(), 0, "no Diffie-Hellman");
        assert_eq!(host.pending_count(), 0);
        assert_eq!(host.cookie_replies(), 1);
        // With the cookie: an ordinary handshake.
        let msg1 = with_cookie(&reply, ipad.msg1());
        let out = sends(&host.handle_datagram(T0 + ms(1), &ADDR, &msg1, &creds));
        assert_eq!(out.len(), 1);
        assert_eq!(wire::classify(&out[0]), V3Kind::Handshake2);
        assert_eq!(host.msg1_reads(), 1);
        assert!(host.pending_session(&DEV).is_some());
    }

    #[test]
    fn unknown_dev_ids_get_no_cookie_reply() {
        let (mut host, creds) = setup_with(CookieMode::Always);
        let stranger = Initiator::start(&K, &[0xEE; 16], &HOST, 1, &hello(10)).unwrap();
        assert!(host
            .handle_datagram(T0, &ADDR, stranger.msg1(), &creds)
            .is_empty());
        assert_eq!(host.cookie_replies(), 0);
    }

    #[test]
    fn a_cookie_is_good_only_from_the_address_it_was_sent_to() {
        let (mut host, creds) = setup_with(CookieMode::Always);
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        let reply = only_cookie_reply(
            &host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds),
            ADDR,
            ipad.msg1(),
        );
        let msg1 = with_cookie(&reply, ipad.msg1());
        // The same bytes from anywhere else: a new cookie reply, nothing more.
        only_cookie_reply(&host.handle_datagram(T0, &2, &msg1, &creds), 2, ipad.msg1());
        assert_eq!(host.msg1_reads(), 0);
        // A forged MAC from the right address is no better.
        let mut forged = msg1.clone();
        let last = forged.len() - 1;
        forged[last] ^= 1;
        only_cookie_reply(
            &host.handle_datagram(T0, &ADDR, &forged, &creds),
            ADDR,
            ipad.msg1(),
        );
        assert_eq!(host.msg1_reads(), 0);
    }

    /// Under load the cookie comes before everything that answers: cached
    /// Stale answers, message 2 resends and the live address's reserve.
    #[test]
    fn under_load_cached_answers_and_resends_need_a_cookie_too() {
        let (mut host, creds) = setup_with(CookieMode::Always);
        let round_trip = |host: &mut HostSessions<u32>, from: u32, msg1: &[u8]| {
            let out = host.handle_datagram(T0, &from, msg1, &creds);
            let reply = only_cookie_reply(&out, from, msg1);
            sends(&host.handle_datagram(T0, &from, &with_cookie(&reply, msg1), &creds))
        };
        // A pending attempt: its message 1 again, without a cookie.
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        assert_eq!(round_trip(&mut host, ADDR, ipad.msg1()).len(), 1);
        let out = host.handle_datagram(T0 + ms(200), &ADDR, ipad.msg1(), &creds);
        only_cookie_reply(&out, ADDR, ipad.msg1());
        // A cached Stale answer, replayed from elsewhere without a cookie.
        *creds.timestamp.borrow_mut() = 1000;
        let stale = Initiator::start(&K, &DEV, &HOST, 2, &hello(900)).unwrap();
        assert_eq!(round_trip(&mut host, 5, stale.msg1()).len(), 1, "Stale");
        let out = host.handle_datagram(T0 + ms(300), &6, stale.msg1(), &creds);
        only_cookie_reply(&out, 6, stale.msg1());
        // The live address, spoofed: only cookie replies, to the iPad.
        let (mut host, creds) = setup_with(CookieMode::Off);
        live(&mut host, &creds, 10, T0);
        host.config.cookies = CookieMode::Always;
        let before = host.msg1_reads();
        for i in 0..50u64 {
            let forged = Initiator::start(&[7; 32], &DEV, &HOST, 1, &hello(100 + i)).unwrap();
            let out = host.handle_datagram(T0 + ms(5), &ADDR, forged.msg1(), &creds);
            only_cookie_reply(&out, ADDR, forged.msg1());
        }
        assert_eq!(host.msg1_reads(), before);
    }

    /// Phase-1 iPads send no cookie: they connect whenever the host isn't
    /// under load, get only cookie replies (which they drop) while it is,
    /// and connect again once the load has passed.
    #[test]
    fn a_client_without_cookies_connects_whenever_the_host_is_not_under_load() {
        let (mut host, creds) = setup();
        let plain = |host: &mut HostSessions<u32>, at: Duration, ts: u64| {
            let ipad = Initiator::start(&K, &DEV, &HOST, ts as u32, &hello(ts)).unwrap();
            let out = sends(&host.handle_datagram(at, &ADDR, ipad.msg1(), &creds));
            out.len() == 1 && wire::classify(&out[0]) == V3Kind::Handshake2
        };
        assert!(!host.under_load(T0));
        assert!(plain(&mut host, T0, 10));
        // A flood: message 1s for an unknown dev_id from many sources. They
        // cost nothing, but they're arrivals.
        let junk = Initiator::start(&K, &[0xEE; 16], &HOST, 1, &hello(1)).unwrap();
        let start = T0 + Duration::from_secs(1);
        for i in 0..400u32 {
            host.handle_datagram(start, &(10_000 + i), junk.msg1(), &creds);
        }
        assert!(host.under_load(start));
        assert!(!plain(&mut host, start + ms(10), 20), "only a cookie reply");
        // The second after still counts: the load doesn't flap at the edge.
        let next = start + ms(1500);
        assert!(host.under_load(next));
        // Two quiet seconds later it's over.
        let after = start + Duration::from_secs(2);
        assert!(!host.under_load(after));
        assert!(plain(&mut host, after, 30));
    }

    #[test]
    fn half_the_handshake_budget_in_a_second_is_load() {
        let mut creds = Creds::default();
        let ids: Vec<Id16> = (0..100u16)
            .map(|i| {
                let mut id = [0u8; 16];
                id[..2].copy_from_slice(&i.to_le_bytes());
                id
            })
            .collect();
        for id in &ids {
            creds.keys.insert(*id, K);
        }
        let mut config = HostConfig::new(HOST);
        config.max_pending = 1000;
        let mut host: HostSessions<u32> =
            HostSessions::new(config, Box::new(SeededRandom::new(9)), T0, WALL);
        for (i, id) in ids.iter().enumerate() {
            assert!(!host.under_load(T0), "{i} handshakes");
            let ipad = Initiator::start(&K, id, &HOST, 1, &hello(10)).unwrap();
            host.handle_datagram(T0, &(i as u32), ipad.msg1(), &creds);
        }
        assert_eq!(host.handshakes_performed(), 100);
        assert!(host.under_load(T0));
        assert!(!host.under_load(T0 + Duration::from_secs(1)));
    }

    /// 10,000 spoofed message 1s a second for the iPad's own dev_id, from
    /// 1,000,000 sources, for 5 s, half of them replays of its genuine old
    /// message 1s. Once the load is on, none is read, nothing reaches
    /// Diffie-Hellman, each gets at most one smaller reply, and the iPad
    /// reconnects through the cookie in the middle of it.
    #[test]
    fn a_spoofed_flood_never_reaches_the_crypto_and_never_starves_the_ipad() {
        let (mut host, creds) = setup();
        *creds.timestamp.borrow_mut() = 1000;
        let old: Vec<Vec<u8>> = (0..20u64)
            .map(|i| {
                let ipad = Initiator::start(&K, &DEV, &HOST, i as u32, &hello(500 + i)).unwrap();
                ipad.msg1().to_vec()
            })
            .collect();
        let forged: Vec<Vec<u8>> = (0..20u64)
            .map(|i| {
                let ipad = Initiator::start(&[7; 32], &DEV, &HOST, 1, &hello(2000 + i)).unwrap();
                ipad.msg1().to_vec()
            })
            .collect();
        let mut rng = SeededRandom::new(77);
        let mut reads_once_loaded = None;
        let mut reconnected = false;
        let mut replies = 0u64;
        for tick in 0..500u64 {
            let at = T0 + ms(tick * 10);
            for i in 0..100usize {
                let mut source = [0u8; 4];
                rng.fill(&mut source);
                let source = 10_000 + u32::from_le_bytes(source) % 1_000_000;
                let msg1 = if i % 2 == 0 {
                    &old[i / 2 % 20]
                } else {
                    &forged[i / 2 % 20]
                };
                let out = host.handle_datagram(at, &source, msg1, &creds);
                assert!(out.len() <= 1);
                for o in &out {
                    let HostOutput::Send { datagram, .. } = o else {
                        panic!("only sends")
                    };
                    assert!(datagram.len() < msg1.len());
                    if reads_once_loaded.is_some() {
                        assert!(cookie::is_reply(datagram), "only cookie replies");
                    }
                    replies += 1;
                }
            }
            if reads_once_loaded.is_none() && host.under_load(at) {
                reads_once_loaded = Some((host.msg1_reads(), host.handshakes_performed()));
            }
            if tick == 300 {
                let ipad = Initiator::start(&K, &DEV, &HOST, 9, &hello(5000)).unwrap();
                let out = host.handle_datagram(at, &ADDR, ipad.msg1(), &creds);
                let reply = only_cookie_reply(&out, ADDR, ipad.msg1());
                let msg1 = with_cookie(&reply, ipad.msg1());
                let out = sends(&host.handle_datagram(at, &ADDR, &msg1, &creds));
                reconnected = out.len() == 1 && wire::classify(&out[0]) == V3Kind::Handshake2;
            }
        }
        // Before it, the phase-1 budgets: reads up to the load threshold, and
        // Stale answers within the dev_id's 5 a second.
        let (reads, handshakes) = reads_once_loaded.expect("the flood is load");
        assert!(reads <= 400, "{reads} reads before the load was on");
        assert!(handshakes <= 5);
        assert_eq!(host.msg1_reads(), reads + 1, "only the iPad's, after");
        assert_eq!(
            host.handshakes_performed(),
            handshakes + 1,
            "only the iPad's"
        );
        assert!(reconnected);
        assert!(replies <= 50_000);
        assert!(host.pending_session(&DEV).is_some());
    }

    /// A real address that got a cookie and floods with it is still held to
    /// its per-source limit.
    #[test]
    fn a_valid_cookie_never_lifts_the_per_source_limit() {
        let (mut host, creds) = setup_with(CookieMode::Always);
        let mut reads = Vec::new();
        for i in 0..100u64 {
            let forged = Initiator::start(&[7; 32], &DEV, &HOST, 1, &hello(100 + i)).unwrap();
            let out = host.handle_datagram(T0, &9, forged.msg1(), &creds);
            let reply = only_cookie_reply(&out, 9, forged.msg1());
            // The attacker can't open a reply sealed under K, but say it
            // could: the cookie only proves the address.
            let parsed = cookie::CookieReply::parse(&reply).unwrap();
            let value = cookie::open(
                &cookie::session_key(&K, &DEV),
                &parsed,
                &cookie::msg1_digest(forged.msg1()),
            )
            .unwrap();
            host.handle_datagram(T0, &9, &cookie::attach(forged.msg1(), &value), &creds);
            reads.push(host.msg1_reads());
        }
        assert_eq!(*reads.last().unwrap(), 20, "the per-source limit");
    }

    /// The iPad's message 1 was captured and its message 2 lost; spoofed
    /// copies arrive first from 16 sources, then one more every 100 ms,
    /// far below the load threshold. Every copy from elsewhere gets only a
    /// cookie reply, and every retry of the iPad gets message 2.
    #[test]
    fn low_rate_spoofed_copies_never_take_the_ipads_message_2_resends() {
        let (mut host, creds) = setup();
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        // The first copy makes the pending session; the rest are refused
        // admission without a cookie.
        assert_eq!(
            sends(&host.handle_datagram(T0, &100, ipad.msg1(), &creds)).len(),
            1
        );
        for source in 101..116u32 {
            let out = host.handle_datagram(T0, &source, ipad.msg1(), &creds);
            only_cookie_reply(&out, source, ipad.msg1());
        }
        let mut msg1 = ipad.msg1().to_vec();
        let mut received = 0;
        for tick in 0..40u64 {
            let at = T0 + ms(tick * 50);
            if tick % 2 == 0 {
                let out = host.handle_datagram(at, &999, ipad.msg1(), &creds);
                only_cookie_reply(&out, 999, ipad.msg1());
            }
            if tick % 5 == 0 {
                // The iPad's retry every 250 ms, as the client sends it: with
                // the cookie once it has one.
                let out = sends(&host.handle_datagram(at + ms(1), &ADDR, &msg1, &creds));
                match &out[..] {
                    [d] if cookie::is_reply(d) => msg1 = with_cookie(d, ipad.msg1()),
                    [d] if wire::classify(d) == V3Kind::Handshake2 => received += 1,
                    other => panic!("{} outputs", other.len()),
                }
            }
            assert!(!host.under_load(at));
        }
        assert_eq!(received, 7, "every retry after the cookie round trip");
        assert_eq!(host.pending_count(), 1);
    }

    /// The iPad's address and another port on its IP, for the tests below.
    fn two_ports() -> (HostSessions<SocketAddr>, SocketAddr, SocketAddr) {
        let host = HostSessions::new(
            HostConfig::new(HOST),
            Box::new(SeededRandom::new(1)),
            T0,
            WALL,
        );
        let old_port: SocketAddr = "192.0.2.1:40000".parse().unwrap();
        let ipad: SocketAddr = "192.0.2.1:40001".parse().unwrap();
        (host, old_port, ipad)
    }

    /// After a NAT rebind, cookie-less replays of a cached Stale answer's
    /// message 1 to its first port never take the resends of the iPad on
    /// its new port, which came back with a cookie.
    #[test]
    fn replays_to_the_old_port_never_take_a_rebound_ipads_cached_answer() {
        let (_, creds) = setup();
        *creds.timestamp.borrow_mut() = 1000;
        let (mut host, old_port, ipad) = two_ports();
        let attempt = Initiator::start(&K, &DEV, &HOST, 1, &hello(500)).unwrap();
        let first = sends(&host.handle_datagram(T0, &old_port, attempt.msg1(), &creds));
        assert_eq!(first.len(), 1);
        let reply = sends(&host.handle_datagram(T0 + ms(1), &ipad, attempt.msg1(), &creds));
        assert!(reply.len() == 1 && cookie::is_reply(&reply[0]));
        let with = with_cookie(&reply[0], attempt.msg1());
        let mut received = 0;
        for tick in 0..8u64 {
            let at = T0 + ms(2 + tick * 250);
            for _ in 0..5 {
                host.handle_datagram(at, &old_port, attempt.msg1(), &creds);
            }
            let out = sends(&host.handle_datagram(at + ms(1), &ipad, &with, &creds));
            if out == first {
                received += 1;
            }
            assert!(!host.under_load(at));
        }
        assert_eq!(received, 8, "every retry from the new port");
    }

    /// Forged message 1s from another port on the iPad's IP, past the IP's
    /// read limit, never keep the iPad's own message 1 from being read: it
    /// gets a cookie reply and is read on its address's own lane.
    #[test]
    fn another_port_on_the_ipads_ip_never_uses_up_its_reads() {
        let (_, creds) = setup();
        let (mut host, old_port, ipad) = two_ports();
        let mut connected = 0;
        for second in 0..4u64 {
            let at = T0 + Duration::from_secs(second);
            for i in 0..25u64 {
                let forged =
                    Initiator::start(&[7; 32], &DEV, &HOST, 1, &hello(100 * second + i)).unwrap();
                host.handle_datagram(at, &old_port, forged.msg1(), &creds);
            }
            let attempt = Initiator::start(&K, &DEV, &HOST, 2, &hello(10 + second)).unwrap();
            let out = sends(&host.handle_datagram(at, &ipad, attempt.msg1(), &creds));
            assert!(
                out.len() == 1 && cookie::is_reply(&out[0]),
                "the IP's limit: a cookie"
            );
            let msg1 = with_cookie(&out[0], attempt.msg1());
            let out = sends(&host.handle_datagram(at, &ipad, &msg1, &creds));
            if out.len() == 1 && wire::classify(&out[0]) == V3Kind::Handshake2 {
                connected += 1;
            }
            assert!(!host.under_load(at));
        }
        assert_eq!(connected, 4);
    }

    /// Captured old genuine message 1s replayed from spoofed sources, past
    /// the dev_id's Stale budget, never keep the iPad's own Stale answer
    /// from it: it gets a cookie reply and is answered on the lane only a
    /// message 1 with a cookie reaches.
    #[test]
    fn replayed_old_message_1s_never_use_up_the_ipads_stale_answer() {
        let (mut host, creds) = setup();
        *creds.timestamp.borrow_mut() = 1_000_000;
        let mut answered = 0;
        for second in 0..4u64 {
            let at = T0 + Duration::from_secs(second);
            for i in 0..6u64 {
                let old =
                    Initiator::start(&K, &DEV, &HOST, 1, &hello(1 + 10 * second + i)).unwrap();
                host.handle_datagram(at, &(500 + (10 * second + i) as u32), old.msg1(), &creds);
            }
            let mut ipad = Initiator::start(&K, &DEV, &HOST, 2, &hello(900 + second)).unwrap();
            let out = sends(&host.handle_datagram(at, &ADDR, ipad.msg1(), &creds));
            assert!(
                out.len() == 1 && cookie::is_reply(&out[0]),
                "over the shared budget"
            );
            let msg1 = with_cookie(&out[0], ipad.msg1());
            let out = sends(&host.handle_datagram(at, &ADDR, &msg1, &creds));
            if out.len() == 1
                && matches!(ipad.read_msg2(&out[0]), Ok((Msg2Payload::Stale { .. }, _)))
            {
                answered += 1;
            }
            assert!(!host.under_load(at));
        }
        assert_eq!(answered, 4);
    }

    /// Message 1 with the cookie the reply carries, for `id`'s key.
    fn with_cookie_for(reply: &[u8], msg1: &[u8], id: &Id16, k: &Key32) -> Vec<u8> {
        let parsed = cookie::CookieReply::parse(reply).expect("a cookie reply");
        let key = cookie::session_key(k, id);
        let value = cookie::open(&key, &parsed, &cookie::msg1_digest(msg1)).expect("opens");
        cookie::attach(msg1, &value)
    }

    /// Spoofed replays of captured old message 1s push the iPad's cached
    /// Stale answer out of the 8-entry cache, while its message 1 is still
    /// remembered. Its retry gets a cookie reply instead of silence, and
    /// with the cookie is answered again.
    #[test]
    fn an_evicted_cached_answer_is_answered_again_through_the_cookie() {
        let (mut host, creds) = setup();
        *creds.timestamp.borrow_mut() = 1_000_000;
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(900)).unwrap();
        let answer = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds));
        assert_eq!(answer.len(), 1);
        // Its answer is lost; 9 captured old ones, replayed from elsewhere
        // within the budget, each get a fresh answer and evict it.
        for i in 0..9u64 {
            let at = T0 + Duration::from_secs(1 + i / 4);
            let old = Initiator::start(&K, &DEV, &HOST, 1, &hello(100 + i)).unwrap();
            assert_eq!(
                real_answers(&host.handle_datagram(at, &(500 + i as u32), old.msg1(), &creds)),
                1
            );
        }
        let at = T0 + Duration::from_secs(4);
        assert!(!host.under_load(at));
        let out = host.handle_datagram(at, &ADDR, ipad.msg1(), &creds);
        let msg1 = with_cookie(&only_cookie_reply(&out, ADDR, ipad.msg1()), ipad.msg1());
        let out = sends(&host.handle_datagram(at, &ADDR, &msg1, &creds));
        assert_eq!(out.len(), 1);
        assert!(!cookie::is_reply(&out[0]), "answered again");
    }

    /// Another paired device's cookie, from its own address, is no use with
    /// the iPad's captured message 1: it binds that device's dev_id.
    #[test]
    fn another_devices_cookie_never_verifies_the_ipads_message_1() {
        let (mut host, mut creds) = setup_with(CookieMode::Always);
        let other: Id16 = [0xD1; 16];
        let k_other: Key32 = [0x43; 32];
        creds.keys.insert(other, k_other);
        let theirs = Initiator::start(&k_other, &other, &HOST, 1, &hello(10)).unwrap();
        let out = host.handle_datagram(T0, &9, theirs.msg1(), &creds);
        let reply = only_cookie_reply(&out, 9, theirs.msg1());
        let parsed = cookie::CookieReply::parse(&reply).unwrap();
        let value = cookie::open(
            &cookie::session_key(&k_other, &other),
            &parsed,
            &cookie::msg1_digest(theirs.msg1()),
        )
        .unwrap();
        // The iPad's message 1 with that cookie, from that device's address.
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        let forged = cookie::attach(ipad.msg1(), &value);
        let reads = host.msg1_reads();
        let out = host.handle_datagram(T0, &9, &forged, &creds);
        only_cookie_reply(&out, 9, ipad.msg1());
        assert_eq!(host.msg1_reads(), reads, "not read");
        assert_eq!(host.pending_count(), 0);
    }

    /// Recorded cookie-bearing message 1s, replayed from the address they
    /// came from once the 30 s replay memory has passed, use up only that
    /// address's lane: the iPad, rebound to a new address, still gets its
    /// Stale answer.
    #[test]
    fn recorded_cookie_message_1s_never_take_a_rebound_ipads_stale_lane() {
        let (_, creds) = setup();
        *creds.timestamp.borrow_mut() = 1_000_000;
        let mut host: HostSessions<u32> = {
            let mut config = HostConfig::new(HOST);
            config.cookies = CookieMode::Always;
            HostSessions::new(config, Box::new(SeededRandom::new(1)), T0, WALL)
        };
        let (old, new) = (40u32, 41u32);
        let recorded: Vec<Vec<u8>> = (0..12u64)
            .map(|i| {
                let attempt = Initiator::start(&K, &DEV, &HOST, 1, &hello(100 + i)).unwrap();
                let at = T0 + Duration::from_secs(i / 4);
                let out = host.handle_datagram(at, &old, attempt.msg1(), &creds);
                let msg1 = with_cookie(
                    &only_cookie_reply(&out, old, attempt.msg1()),
                    attempt.msg1(),
                );
                host.handle_datagram(at, &old, &msg1, &creds);
                msg1
            })
            .collect();
        // 31 s later the cookies are still good, and the replay memory is
        // gone: all 12 replayed from the old address within one second.
        let at = T0 + Duration::from_secs(34);
        host.poll(at);
        for msg1 in &recorded {
            host.handle_datagram(at, &old, msg1, &creds);
        }
        let ipad = Initiator::start(&K, &DEV, &HOST, 2, &hello(900)).unwrap();
        let out = host.handle_datagram(at, &new, ipad.msg1(), &creds);
        let msg1 = with_cookie(&only_cookie_reply(&out, new, ipad.msg1()), ipad.msg1());
        let out = sends(&host.handle_datagram(at, &new, &msg1, &creds));
        assert_eq!(out.len(), 1);
        assert!(!cookie::is_reply(&out[0]), "its Stale answer");
    }

    /// Another paired device with its own valid cookies at more addresses
    /// than any table holds never uses up the iPad's cookie read lane.
    #[test]
    fn another_device_at_many_addresses_never_takes_the_ipads_reads() {
        let (_, mut creds) = setup();
        let other: Id16 = [0xD1; 16];
        let k_other: Key32 = [0x43; 32];
        creds.keys.insert(other, k_other);
        let mut config = HostConfig::new(HOST);
        config.cookies = CookieMode::Always;
        config.max_pending = 10_000;
        config.dh_per_second = u32::MAX;
        let mut host: HostSessions<u32> =
            HostSessions::new(config, Box::new(SeededRandom::new(3)), T0, WALL);
        for addr in 0..1100u32 {
            for i in 0..20u64 {
                let theirs = Initiator::start(&k_other, &other, &HOST, 1, &hello(1 + i)).unwrap();
                let out = host.handle_datagram(T0, &(10_000 + addr), theirs.msg1(), &creds);
                let msg1 = with_cookie_for(&sends(&out)[0], theirs.msg1(), &other, &k_other);
                host.handle_datagram(T0, &(10_000 + addr), &msg1, &creds);
            }
        }
        let ipad = Initiator::start(&K, &DEV, &HOST, 1, &hello(10)).unwrap();
        let out = host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds);
        let msg1 = with_cookie(&only_cookie_reply(&out, ADDR, ipad.msg1()), ipad.msg1());
        let reads = host.msg1_reads();
        let out = sends(&host.handle_datagram(T0, &ADDR, &msg1, &creds));
        assert_eq!(host.msg1_reads(), reads + 1, "read");
        assert_eq!(wire::classify(&out[0]), V3Kind::Handshake2);
    }
}
