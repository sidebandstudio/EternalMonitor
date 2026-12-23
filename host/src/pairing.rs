//! Pairing credentials and bounded, clock-injected failed-attempt accounting.
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use eternal_wire::v2::control::{Hello2, HelloStatus, FEATURE_ONLY_DECK};
use eternal_wire::v3::code::Refusal;
use subtle::ConstantTimeEq;
use tracing::{info, warn};

use crate::transport::link::{LinkId, PeerId};

const WINDOW: Duration = Duration::from_secs(60);
const MAX_IPS: usize = 64;
/// Wrong codes the host takes, from every address together, per
/// [`BUDGET_WINDOW`]. The last of them pauses code pairing for the window.
/// Sealed ones have a budget of their own: whoever sends one shows where it
/// is, and each pause after the first is longer ([`LONGEST_PAUSE`]).
pub const CODE_BUDGET: usize = 10;
pub const BUDGET_WINDOW: Duration = Duration::from_secs(600);
/// Each pause for sealed codes without a pairing since the last is twice as
/// long, up to this many times [`BUDGET_WINDOW`].
const LONGEST_PAUSE: u32 = 32;
/// How long after the window last showed the code an iPad may send it.
pub const CODE_SHOWN: Duration = Duration::from_secs(180);

/// How long the QR code shows the same key.
pub const QR_LIFE: Duration = Duration::from_secs(600);
/// How long a key still works once the QR code shows another: for an iPad
/// that scanned it just before, or lost the answer and asks again.
pub const QR_GRACE: Duration = Duration::from_secs(120);

pub fn new_token() -> Result<[u8; 16], getrandom::Error> {
    loop {
        let mut token = [0; 16];
        getrandom::fill(&mut token)?;
        if token != [0; 16] {
            return Ok(token);
        }
    }
}

pub fn token_hex(token: &[u8; 16]) -> String {
    token.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn parse_token(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut token = [0; 16];
    for (i, byte) in token.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    (token != [0; 16]).then_some(token)
}

fn identity_proof(token: &[u8; 16], message: &[u8]) -> [u8; 32] {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token);
    ring::hmac::sign(&key, message)
        .as_ref()
        .try_into()
        .expect("SHA-256 is 32 bytes")
}

fn random_code(previous: u32) -> Result<u32, getrandom::Error> {
    // Rejection sampling avoids modulo bias. Exclude 000000 (wire sentinel)
    // and the preceding code so a rotation always changes what the user sees.
    loop {
        let mut bytes = [0; 4];
        getrandom::fill(&mut bytes)?;
        let value = u32::from_ne_bytes(bytes);
        if value < u32::MAX - u32::MAX % 999_999 {
            let code = value % 999_999 + 1;
            if code != previous {
                return Ok(code);
            }
        }
    }
}

/// The key in the QR code. It pairs an iPad as the six digits do, and is
/// only ever kept in memory.
struct QrKey {
    key: [u8; 16],
    until: Instant,
}

impl QrKey {
    fn new(now: Instant) -> Result<Self, getrandom::Error> {
        Ok(Self {
            key: new_token()?,
            until: now + QR_LIFE,
        })
    }

    fn opens(&self, key: &[u8; 16], now: Instant) -> bool {
        bool::from(key.ct_eq(&self.key)) && now < self.until + QR_GRACE
    }
}

pub struct Pairing {
    pub required: bool,
    token: [u8; 16],
    code: u32,
    qr: QrKey,
    /// The key the QR code showed before this one.
    qr_before: Option<QrKey>,
    /// The PC seals its connections: v3 is on.
    private: bool,
    /// There is a window, which last showed the code at `code_seen`.
    window: bool,
    code_seen: Option<Instant>,
    /// An iPad without v3 used the QR code, which also has a key for v3.
    qr_used: bool,
    news: Vec<NewPairing>,
    /// The token changed, and the settings don't have the new one yet.
    unsaved: bool,
    limiter: RateLimiter,
    budget: CodeBudget,
    /// Browsers' own, so theirs never pauses the iPads' codes.
    browser_budget: CodeBudget,
    /// The same for codes that came sealed. An unsealed one can carry
    /// anybody's address, so it never counts here.
    sealed_limiter: RateLimiter,
    sealed_budget: CodeBudget,
    /// Pauses for sealed codes since a device last paired.
    sealed_pauses: u32,
    /// The iPads that connect without v3.
    pub ipads: crate::ipads::Ipads,
}

/// New pairings the window still has to say something about: as many as there
/// can be pairings.
const NEWS_KEPT: usize = eternal_wire::v3::host::MAX_CREDENTIALS;

/// A device that paired just now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPairing {
    pub name: String,
    /// Its place among the v3 pairings. `None` for one without v3: it has the
    /// token that all of those have.
    pub slot: Option<[u8; 16]>,
}

pub struct Grant {
    pub token: [u8; 16],
    pub used_code: bool,
    /// With the key the QR code shows now.
    pub used_qr: bool,
    /// The iPad paired just now, with the code, the QR code or over USB, and
    /// gets the token in the ACK. An iPad that presented the token already
    /// has it.
    pub new_pairing: bool,
    /// It presented the token, the code or the QR code, or is on the cable.
    /// With pairing off, any iPad gets in, and this tells who would have.
    pub paired: bool,
}

impl Pairing {
    pub fn new(required: bool, token: [u8; 16]) -> Result<Self, getrandom::Error> {
        assert_ne!(token, [0; 16]);
        Ok(Self {
            required,
            token,
            code: random_code(0)?,
            qr: QrKey::new(Instant::now())?,
            qr_before: None,
            private: false,
            window: false,
            code_seen: None,
            qr_used: false,
            news: Vec::new(),
            unsaved: false,
            limiter: RateLimiter::default(),
            budget: CodeBudget::default(),
            browser_budget: CodeBudget::default(),
            sealed_limiter: RateLimiter::default(),
            sealed_budget: CodeBudget::default(),
            sealed_pauses: 0,
            ipads: Default::default(),
        })
    }

    pub fn configure(&mut self, required: bool, token: [u8; 16]) {
        assert_ne!(token, [0; 16]);
        self.required = required;
        self.token = token;
    }

    /// What a paired device holds, whether or not pairing is on.
    pub fn token(&self) -> [u8; 16] {
        self.token
    }
    pub fn code(&self) -> u32 {
        self.code
    }
    /// The key for the QR code now, a new one when the last has run out.
    pub fn qr_key(&mut self, now: Instant) -> Result<[u8; 16], getrandom::Error> {
        if now >= self.qr.until {
            self.renew_qr(now)?;
        }
        Ok(self.qr.key)
    }

    /// The QR code shows another key from now on.
    pub fn renew_qr(&mut self, now: Instant) -> Result<(), getrandom::Error> {
        let mut before = std::mem::replace(&mut self.qr, QrKey::new(now)?);
        before.until = before.until.min(now);
        self.qr_before = Some(before);
        Ok(())
    }

    /// The QR code was used: its key ends at once, and so does the one
    /// before it.
    pub fn end_qr(&mut self, now: Instant) -> Result<(), getrandom::Error> {
        self.qr = QrKey::new(now)?;
        self.qr_before = None;
        Ok(())
    }

    /// Debug builds only: the key the QR code shows in a test's pictures.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn set_test_qr_key(&mut self, key: [u8; 16]) {
        self.qr.key = key;
    }

    pub fn ack_token(&self) -> [u8; 16] {
        if self.required {
            self.token
        } else {
            [0; 16]
        }
    }

    /// Said at startup and whenever pairing is turned off. The user chose
    /// it, so it is not a warning.
    pub fn log_if_off(&self) {
        if !self.required {
            info!("Pairing is off: any iPad on the network can connect without a code");
        }
    }

    pub fn log_code(&self) {
        info!(pairing_code = %format_args!("{:06}", self.code), "Pairing code ready");
    }

    pub fn rotate_code(&mut self) -> Result<(), getrandom::Error> {
        self.code = random_code(self.code)?;
        self.code_seen = None;
        self.log_code();
        Ok(())
    }

    /// v3 is on: what pairs a device ends once it was used, every new pairing
    /// is said ([`Self::news`]), and with a window the code counts only while
    /// that shows it ([`CODE_SHOWN`]).
    pub fn turn_private(&mut self) {
        self.private = true;
    }

    pub fn has_window(&mut self) {
        self.window = true;
    }

    pub fn is_private(&self) -> bool {
        self.private
    }

    /// The person has the code in front of them: the window that shows it is
    /// the one they use, or they asked for the code there.
    pub fn code_is_shown(&mut self, now: Instant) {
        self.code_seen = Some(now);
    }

    /// Whether a typed code counts. The window shows it only then.
    pub fn code_counts(&self, now: Instant) -> bool {
        !(self.private && self.window)
            || self
                .code_seen
                .is_some_and(|at| now.saturating_duration_since(at) < CODE_SHOWN)
    }

    /// A device paired: the next pause for sealed codes is a short one again,
    /// and the window says so.
    pub fn paired(&mut self, new: NewPairing) {
        self.sealed_pauses = 0;
        if self.private {
            self.news.retain(|old| *old != new);
            self.news.push(new);
            let old = self.news.len().saturating_sub(NEWS_KEPT);
            self.news.drain(..old);
        }
    }

    /// A device without v3 used the grant, which its code or QR code gave it.
    pub fn use_up(
        &mut self,
        grant: &Grant,
        from: PeerId,
        now: Instant,
    ) -> Result<(), getrandom::Error> {
        if grant.used_code {
            self.rotate_code()
        } else if self.private && !from.link.is_usb() {
            self.qr_used = true;
            self.end_qr(now)
        } else if grant.used_qr {
            self.renew_qr(now)
        } else {
            Ok(())
        }
    }

    /// Whether a device without v3 used the QR code since the last call.
    pub fn take_qr_used(&mut self) -> bool {
        std::mem::take(&mut self.qr_used)
    }

    /// The devices that paired and haven't been acknowledged, oldest first.
    pub fn news(&self) -> &[NewPairing] {
        &self.news
    }

    /// The person has seen this one.
    pub fn seen(&mut self, new: &NewPairing) {
        self.news.retain(|old| old != new);
    }

    /// The v3 device in `slot`, or every one of them, was removed.
    fn no_news_of(&mut self, slot: Option<&[u8; 16]>) {
        self.news
            .retain(|new| slot.is_some() && new.slot.as_ref() != slot);
    }

    /// The device in `slot` of the v3 pairings, or all of them, are removed.
    /// Every token, code and QR key from before ends with it.
    pub fn removed(&mut self, slot: Option<&[u8; 16]>) -> Result<(), getrandom::Error> {
        self.no_news_of(slot);
        self.regenerate_token()
    }

    /// How much longer code pairing stays paused after too many wrong
    /// codes. QR codes, USB and paired iPads work meanwhile. With v3 on, a
    /// pause for unsealed codes alone isn't one: sealed ones go on
    /// ([`Self::older_paused`]).
    pub fn code_pairing_paused(&self, now: Instant) -> Option<Duration> {
        if self.private {
            self.sealed_budget.left(now)
        } else {
            self.budget.left(now)
        }
    }

    /// How much longer no code lets an iPad without v3 in, while others may
    /// type it.
    pub fn older_paused(&self, now: Instant) -> Option<Duration> {
        self.budget.left(now).filter(|_| self.private)
    }

    /// Resumes code pairing from the PC, with a full budget, no address
    /// limits and a new code.
    pub fn resume_code_pairing(&mut self) -> Result<(), getrandom::Error> {
        self.rotate_code()?;
        self.budget = CodeBudget::default();
        self.browser_budget = CodeBudget::default();
        self.limiter = RateLimiter::default();
        self.sealed_budget = CodeBudget::default();
        self.sealed_limiter = RateLimiter::default();
        self.sealed_pauses = 0;
        info!("Code pairing resumed from the PC");
        Ok(())
    }

    /// The answer to an iPad checking that this is the PC it paired with, at
    /// the address it asked: HMAC-SHA256 keyed with the pairing token over
    /// the nonce, the port and the addresses this PC receives the stream on
    /// (`identity_message`). Only a PC holding the token can make it, and the
    /// token never leaves.
    pub fn identity_proof(&self, nonce: &[u8; 16], port: u16, addresses: &[[u8; 4]]) -> [u8; 32] {
        identity_proof(
            &self.token,
            &eternal_wire::v2::control::identity_message(nonce, port, addresses),
        )
    }

    /// What an iPad with the token says over the cable instead of it, for the
    /// one HELLO2 with this nonce.
    fn cable_word(&self, client_nonce: u32) -> [u8; 16] {
        let mac = identity_proof(
            &self.token,
            &[b"EM v3 cable".as_slice(), &client_nonce.to_le_bytes()].concat(),
        );
        *mac.first_chunk().expect("SHA-256 is 32 bytes")
    }

    /// Whether the nonce asks for an older PC. An iPad that seals its
    /// connection to a PC of this name marks it so with the token, and only
    /// one that can't seal its own says that it has it.
    pub fn asks_for_an_older_pc(&self, nonce: &[u8; 16]) -> bool {
        let (random, mark) = nonce.split_at(8);
        let mac = identity_proof(&self.token, &[b"EM v3 older", random].concat());
        bool::from(mac[..8].ct_eq(mark))
    }

    /// Another token, code and QR key: whoever has one of the old ones pairs
    /// again.
    pub fn regenerate_token(&mut self) -> Result<(), getrandom::Error> {
        let qr = QrKey::new(Instant::now())?;
        self.rotate_code()?;
        self.renew_token()?;
        self.qr = qr;
        self.qr_before = None;
        Ok(())
    }

    /// With v3 only, every device on the network needs a code or a key.
    pub fn ask_everyone(&mut self) {
        self.required = true;
    }

    /// Another token: iPads that connect with it pair again.
    pub fn renew_token(&mut self) -> Result<(), getrandom::Error> {
        self.token = new_token()?;
        self.ipads.new_token();
        self.unsaved = true;
        self.news.retain(|new| new.slot.is_some());
        Ok(())
    }

    /// Whether the settings are to be saved for a new token. Once for each.
    pub fn take_unsaved(&mut self) -> bool {
        std::mem::take(&mut self.unsaved)
    }

    /// Whether the host offers v3 to the iPad behind `hello` ([`Offer`]), and
    /// the token the offer is for. Over the cable that is one for the iPad that
    /// shows it has the token. An iPad with a code or a QR code to give pairs
    /// with that first. While pairing is off, one on the network gets
    /// none: a key would outlast the switch. So does one that moved before,
    /// as each moves once, one without a number to know it by, and every one
    /// once [`FREE_MOVES`](crate::ipads::FREE_MOVES) have moved with this
    /// token: they pair with the code.
    ///
    /// [`Offer`]: eternal_wire::v2::control::Offer
    pub fn offers(&self, peer: PeerId, hello: &Hello2) -> Option<Option<[u8; 16]>> {
        if peer.link.is_usb() {
            let word = self.cable_word(hello.client_nonce);
            let has_token = bool::from(hello.auth_token.ct_eq(&word));
            return Some(has_token.then_some(self.token));
        }
        let moves = self.required && self.is_paired(hello) && hello.device_id != 0;
        (moves && self.ipads.more_may_move()).then_some(Some(self.token))
    }

    /// Whether `hello` comes from an iPad this PC is paired with. One that
    /// moved to v3 has a key instead, and its token doesn't count.
    pub fn is_paired(&self, hello: &Hello2) -> bool {
        bool::from(hello.auth_token.ct_eq(&self.token)) && !self.has_moved(hello)
    }

    fn has_moved(&self, hello: &Hello2) -> bool {
        self.private && self.ipads.has_moved(hello.device_id)
    }

    pub fn authorize(
        &mut self,
        peer: PeerId,
        hello: &Hello2,
        now: Instant,
    ) -> Result<Grant, HelloStatus> {
        let browser = matches!(peer.link, LinkId::Browser { .. });
        if !self.required && browser {
            // Turning pairing off lets iPads in, never a browser.
            return Err(HelloStatus::Unauthorized);
        }
        if !self.required && (peer.link.is_usb() || !self.has_moved(hello)) {
            let paired = peer.link.is_usb() || self.is_paired(hello);
            // One that shows nothing but its buttons has none until it is
            // paired, so it still is asked to.
            if paired || hello.feature_caps & FEATURE_ONLY_DECK == 0 {
                return Ok(Grant {
                    token: [0; 16],
                    used_code: false,
                    used_qr: false,
                    new_pairing: false,
                    paired,
                });
            }
        }
        if self.is_paired(hello) {
            return Ok(Grant {
                token: self.token,
                used_code: false,
                used_qr: false,
                new_pairing: false,
                paired: true,
            });
        }
        // An iPad with the QR code goes on while typed codes are paused.
        let shown = self.qr.opens(&hello.auth_token, now);
        let before = self.qr_before.as_ref();
        if !browser && (shown || before.is_some_and(|qr| qr.opens(&hello.auth_token, now))) {
            return Ok(Grant {
                token: self.token,
                used_code: false,
                used_qr: shown,
                new_pairing: true,
                paired: true,
            });
        }
        let usb = peer.link.is_usb();
        let source = Source::of(peer);
        let mut request = FailedRequest::from(hello);
        if !self.code_counts(now) {
            // As if it had sent none.
            request.code = 0;
        }
        if source.is_some_and(|source| self.limiter.blocked(source, now)) {
            return Err(HelloStatus::RateLimited);
        }
        let budget = if browser {
            &mut self.browser_budget
        } else {
            &mut self.budget
        };
        if !usb && request.code != 0 && budget.paused(now) {
            return Err(HelloStatus::RateLimited);
        }
        if request.code != 0 && bool::from(request.code.ct_eq(&self.code)) {
            return Ok(Grant {
                token: self.token,
                used_code: true,
                used_qr: false,
                new_pairing: true,
                paired: true,
            });
        }
        if usb {
            return Ok(Grant {
                token: self.token,
                used_code: false,
                used_qr: false,
                new_pairing: true,
                paired: true,
            });
        }
        let mut limited = false;
        if let Some(source) = source {
            if self.limiter.fail(source, request, now) {
                match source {
                    Source::Address(ip) => warn!(%ip, "Pairing rate limited for 60 seconds"),
                    Source::Browsers => {
                        warn!("Pairing from browsers rate limited for 60 seconds")
                    }
                }
                limited = true;
            }
        }
        if browser {
            if request.code != 0 && self.browser_budget.spend(request, BUDGET_WINDOW, now) {
                warn!(
                    wrong_codes = CODE_BUDGET,
                    minutes = BUDGET_WINDOW.as_secs() / 60,
                    "Too many wrong pairing codes from browsers: they can't pair with one for now"
                );
                limited = true;
            }
        } else if request.code != 0 && self.budget.spend(request, BUDGET_WINDOW, now) {
            self.code_pairing_pauses(BUDGET_WINDOW);
            limited = true;
        }
        if limited {
            return Err(HelloStatus::RateLimited);
        }
        Err(HelloStatus::Unauthorized)
    }

    fn code_pairing_pauses(&mut self, pause: Duration) {
        warn!(
            wrong_codes = CODE_BUDGET,
            minutes = pause.as_secs() / 60,
            "Too many wrong pairing codes: code pairing paused, with a new code"
        );
        // A window that shows the code shows the new one.
        let seen = self.code_seen;
        if let Err(error) = self.rotate_code() {
            warn!(%error, "Pairing code rotation failed");
        }
        self.code_seen = seen;
    }

    /// The code a v3 iPad at `peer` may have typed, or why none counts: they
    /// are paused for it, or the window doesn't show one.
    pub fn code_for(&mut self, peer: PeerId, now: Instant) -> Result<u32, Refusal> {
        let limiter = &mut self.sealed_limiter;
        let blocked = Source::of(peer).is_some_and(|source| limiter.blocked(source, now));
        if blocked || self.sealed_budget.paused(now) {
            Err(Refusal::Paused)
        } else if !self.code_counts(now) {
            Err(Refusal::NotShown)
        } else {
            Ok(self.code)
        }
    }

    /// A v3 iPad at `peer` typed a wrong code. `nonce` is its own for the try.
    pub fn wrong_code(&mut self, peer: PeerId, nonce: [u8; 16], now: Instant) {
        let request = nonce.into();
        if let Some(source) = Source::of(peer) {
            if self.sealed_limiter.fail(source, request, now) {
                warn!(%peer, "Pairing rate limited for 60 seconds");
            }
        }
        let longer = 1u32.checked_shl(self.sealed_pauses);
        let pause = BUDGET_WINDOW * longer.unwrap_or(LONGEST_PAUSE).min(LONGEST_PAUSE);
        if self.sealed_budget.spend(request, pause, now) {
            self.sealed_pauses = self.sealed_pauses.saturating_add(1);
            self.code_pairing_pauses(pause);
        }
    }
}

/// Wrong codes from every address together, beside the limit per address.
#[derive(Default)]
struct CodeBudget {
    /// Wrong codes in the last [`BUDGET_WINDOW`], oldest first.
    spent: VecDeque<(Instant, FailedRequest)>,
    paused_until: Option<Instant>,
}

impl CodeBudget {
    /// How much longer the pause lasts.
    fn left(&self, now: Instant) -> Option<Duration> {
        self.paused_until
            .and_then(|until| until.checked_duration_since(now))
            .filter(|left| !left.is_zero())
    }

    fn paused(&mut self, now: Instant) -> bool {
        if self.paused_until.is_some_and(|until| now >= until) {
            *self = Self::default();
        }
        self.paused_until.is_some()
    }

    /// Counts one wrong code. True when it spends the budget and pauses
    /// code pairing for `pause`.
    fn spend(&mut self, request: FailedRequest, pause: Duration, now: Instant) -> bool {
        if self.paused(now) {
            return false;
        }
        while self
            .spent
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= BUDGET_WINDOW)
        {
            self.spent.pop_front();
        }
        // A retransmitted HELLO is the same guess.
        if self.spent.iter().any(|(_, spent)| *spent == request) {
            return false;
        }
        self.spent.push_back((now, request));
        if self.spent.len() < CODE_BUDGET {
            return false;
        }
        self.paused_until = Some(now + pause);
        true
    }
}

/// Whose failed requests count together: each network address on its own,
/// and every browser as one, as their links carry no address.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    Address(IpAddr),
    Browsers,
}

impl Source {
    /// None for the cable, which pairs without a code.
    fn of(peer: PeerId) -> Option<Self> {
        match peer.link {
            LinkId::Udp => peer.addr.map(|addr| Self::Address(addr.ip())),
            LinkId::Usb { .. } => None,
            LinkId::Browser { .. } => Some(Self::Browsers),
        }
    }
}

#[derive(Default)]
struct RateLimiter {
    entries: HashMap<Source, Attempts>,
    // Untracked addresses share a bucket when full. Never evict a live ban:
    // cycling spoofed IPs must not reset another address's failed attempts.
    overflow: Option<Attempts>,
}

struct Attempts {
    since: Instant,
    failures: Vec<FailedRequest>,
    blocked_until: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FailedRequest {
    nonce: u32,
    code: u32,
    token: [u8; 16],
}

/// How often the window asks for the code by itself, whoever wants to pair:
/// at most once a minute, and not at all for a while after the person said
/// twice that it isn't theirs. The code stays a click away in Settings.
#[derive(Default)]
pub(crate) struct Questions {
    last: Option<Instant>,
    /// When the person said no last, and before that.
    refused: [Option<Instant>; 2],
}

/// From one question to the next.
const QUESTION_EVERY: Duration = Duration::from_secs(60);
/// Two questions refused within this time are the last ones for as long.
const REFUSALS_COUNT: Duration = Duration::from_secs(600);

impl Questions {
    /// Whether the window may ask now. If so, that was a question.
    pub(crate) fn allow(&mut self, now: Instant) -> bool {
        let since = |at: Instant| now.saturating_duration_since(at);
        let [last, before] = self.refused;
        let quiet = last.zip(before).is_some_and(|(last, before)| {
            last.saturating_duration_since(before) < REFUSALS_COUNT && since(last) < REFUSALS_COUNT
        });
        let allowed = !quiet && self.last.is_none_or(|at| since(at) >= QUESTION_EVERY);
        if allowed {
            self.last = Some(now);
        }
        allowed
    }

    /// The person said that it isn't theirs.
    pub(crate) fn refused(&mut self, now: Instant) {
        self.refused = [Some(now), self.refused[0]];
    }
}

impl From<[u8; 16]> for FailedRequest {
    fn from(nonce: [u8; 16]) -> Self {
        Self {
            nonce: 0,
            code: u32::MAX,
            token: nonce,
        }
    }
}

impl From<&Hello2> for FailedRequest {
    fn from(hello: &Hello2) -> Self {
        Self {
            nonce: hello.client_nonce,
            code: hello.pairing_code,
            token: hello.auth_token,
        }
    }
}

impl Attempts {
    fn active(&self, now: Instant) -> bool {
        self.blocked_until
            .map_or(now < self.since + WINDOW, |until| now < until)
    }
    fn blocked(&self, now: Instant) -> bool {
        self.blocked_until.is_some_and(|until| now < until)
    }
}

impl RateLimiter {
    fn prune(&mut self, now: Instant) {
        self.entries.retain(|_, entry| entry.active(now));
        if self
            .overflow
            .as_ref()
            .is_some_and(|entry| !entry.active(now))
        {
            self.overflow = None;
        }
    }
    fn blocked(&mut self, source: Source, now: Instant) -> bool {
        self.prune(now);
        self.entries
            .get(&source)
            .or(self.overflow.as_ref())
            .is_some_and(|entry| entry.blocked(now))
    }
    /// True only when this failure starts a ban (one warning per ban).
    fn fail(&mut self, source: Source, request: FailedRequest, now: Instant) -> bool {
        self.prune(now);
        let fresh = || Attempts {
            since: now,
            failures: Vec::with_capacity(5),
            blocked_until: None,
        };
        let entry = if self.entries.contains_key(&source) || self.entries.len() < MAX_IPS {
            self.entries.entry(source).or_insert_with(fresh)
        } else {
            self.overflow.get_or_insert_with(fresh)
        };
        if entry.blocked(now) || entry.failures.contains(&request) {
            return false;
        }
        // HELLO retransmissions retain their nonce and credentials. Count
        // each guess once, even when its rejection ACK was lost or delayed.
        // Changing credentials with the same nonce remains a new guess.
        entry.failures.push(request);
        if entry.failures.len() == 5 {
            entry.blocked_until = Some(now + WINDOW);
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The known answer the wire golden vector and the iPad's tests share.
    #[test]
    fn identity_proof_is_the_shared_known_answer() {
        let token = std::array::from_fn(|index| index as u8 + 1);
        let nonce = std::array::from_fn(|index| 0xA0 + index as u8);
        let pairing = Pairing::new(true, token).unwrap();
        let addresses = [[192, 0, 2, 10], [198, 51, 100, 10]];
        let proof = |nonce: &[u8; 16], port, addresses: &[[u8; 4]]| {
            pairing.identity_proof(nonce, port, addresses)
        };
        let hex: String = proof(&nonce, 9876, &addresses)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(
            hex,
            "18fb81d76bbb96e91101119775ad9766b0c332b2c49441e6f07ec33be1c6d94e"
        );
        // Another token, nonce, port or address gives another proof.
        let other = Pairing::new(true, [9; 16]).unwrap();
        let signed = proof(&nonce, 9876, &addresses);
        assert_ne!(other.identity_proof(&nonce, 9876, &addresses), signed);
        assert_ne!(proof(&[0; 16], 9876, &addresses), signed);
        assert_ne!(proof(&nonce, 9877, &addresses), signed);
        assert_ne!(proof(&nonce, 9876, &addresses[..1]), signed);
        assert_ne!(
            proof(&nonce, 9876, &[[192, 0, 2, 10], [198, 51, 100, 11]]),
            signed
        );
    }

    /// The iPad's tests have the same ones.
    #[test]
    fn the_words_an_ipad_says_for_the_token_are_the_shared_known_answers() {
        let token = std::array::from_fn(|index| index as u8 + 1);
        let pairing = Pairing::new(true, token).unwrap();
        let hex = |bytes: &[u8]| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };
        assert_eq!(
            hex(&pairing.cable_word(0x0102_0304)),
            "e3011644f6af5e115755013a345c3432"
        );
        let marked: Vec<u8> = (0xA0..0xA8)
            .chain([0x7F, 0x8A, 0x7C, 0x72, 0x6E, 0x13, 0x05, 0xD6])
            .collect();
        let marked: [u8; 16] = marked.try_into().unwrap();
        assert!(pairing.asks_for_an_older_pc(&marked));
        let other = Pairing::new(true, [9; 16]).unwrap();
        assert!(!other.asks_for_an_older_pc(&marked));
        assert!(!pairing.asks_for_an_older_pc(&std::array::from_fn(|i| 0xA0 + i as u8)));
    }

    /// Log lines `run` writes on this thread.
    fn logged(run: impl FnOnce()) -> String {
        let buffer = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || Captured(writer.clone()))
            .finish();
        crate::logging::prepare_log_capture();
        tracing::subscriber::with_default(subscriber, run);
        let text = String::from_utf8_lossy(&buffer.lock()).into_owned();
        text
    }

    struct Captured(std::sync::Arc<parking_lot::Mutex<Vec<u8>>>);
    impl std::io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The user turned pairing off: that is a setting, not a warning.
    #[test]
    fn pairing_off_is_logged_at_info() {
        let off = Pairing::new(false, [7; 16]).unwrap();
        let text = logged(|| off.log_if_off());
        assert!(text.contains(" INFO "), "{text}");
        assert!(text.contains("Pairing is off"), "{text}");
        let on = Pairing::new(true, [7; 16]).unwrap();
        assert_eq!(logged(|| on.log_if_off()), "");
    }

    fn guess(nonce: u32) -> FailedRequest {
        FailedRequest {
            nonce,
            code: 0,
            token: [0; 16],
        }
    }

    fn hello(nonce: u32, token: [u8; 16], code: u32) -> Hello2 {
        Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: nonce,
            listen_port: 50000,
            decoder_caps: 0,
            feature_caps: 0,
            screen_px_w: 0,
            screen_px_h: 0,
            screen_pt_w: 0,
            screen_pt_h: 0,
            refresh_hz: 60,
            device_name: String::new(),
            device_id: 1,
            preferred_fps: 0,
            auth_token: token,
            pairing_code: code,
        }
    }

    /// A different address for every guess, so the per-address limit never
    /// applies.
    fn wifi(n: u32) -> PeerId {
        PeerId::udp(std::net::SocketAddr::new(
            IpAddr::V4(std::net::Ipv4Addr::from(0xC000_0200 + n)),
            50000,
        ))
    }

    fn address(ip: &str) -> Source {
        Source::Address(ip.parse().unwrap())
    }

    fn wrong_code(pairing: &Pairing) -> u32 {
        pairing.code() % 999_999 + 1
    }

    #[test]
    fn the_key_in_the_qr_code_runs_out() {
        let mut pairing = Pairing::new(true, [7; 16]).unwrap();
        let start = Instant::now();
        let first = pairing.qr_key(start).unwrap();
        assert_ne!(first, [7; 16], "never the lasting key");
        let takes = |pairing: &mut Pairing, key, now| {
            let grant = pairing.authorize(wifi(1), &hello(1, key, 0), now).ok();
            grant.map(|grant| (grant.token, grant.new_pairing, grant.used_qr))
        };
        let shown = Some(([7; 16], true, true));
        let before = Some(([7; 16], true, false));

        // The same one for a while, and then another. The first goes on
        // working for a moment, whether or not anything showed the new one.
        let over = start + QR_LIFE + Duration::from_secs(1);
        assert_eq!(pairing.qr_key(start + QR_LIFE / 2), Ok(first));
        assert_eq!(takes(&mut pairing, first, over), shown);
        let second = pairing.qr_key(over).unwrap();
        assert_ne!(second, first);
        assert_eq!(takes(&mut pairing, first, over), before);
        assert_eq!(takes(&mut pairing, second, over), shown);
        let gone = over + QR_GRACE;
        assert_eq!(takes(&mut pairing, first, gone), None);
        assert_eq!(takes(&mut pairing, second, gone), shown);

        // Used: the next one is shown, and the used one ends soon.
        pairing.renew_qr(gone).unwrap();
        assert_ne!(pairing.qr_key(gone), Ok(second));
        assert_eq!(takes(&mut pairing, second, gone), before);
        assert_eq!(takes(&mut pairing, second, gone + QR_GRACE), None);

        // Forgetting every iPad ends both at once.
        let third = pairing.qr_key(gone).unwrap();
        pairing.regenerate_token().unwrap();
        for key in [second, third] {
            assert_eq!(takes(&mut pairing, key, gone), None);
        }
    }

    /// As with the lasting key: neither the limits nor the pause for typed
    /// codes hold it up. Browsers pair with the code alone.
    #[test]
    fn the_qr_code_works_while_typed_codes_are_paused() {
        let mut pairing = Pairing::new(true, [7; 16]).unwrap();
        let now = Instant::now();
        for n in 0..CODE_BUDGET as u32 {
            let wrong = wrong_code(&pairing);
            let _ = pairing.authorize(wifi(1), &hello(n, [0; 16], wrong), now);
            let _ = pairing.authorize(wifi(n + 2), &hello(n, [0; 16], wrong), now);
        }
        assert!(pairing.code_pairing_paused(now).is_some());
        let key = pairing.qr_key(now).unwrap();
        assert!(pairing.authorize(wifi(1), &hello(99, key, 0), now).is_ok());
        let browser = pairing.authorize(PeerId::browser(1), &hello(99, key, 0), now);
        assert!(browser.is_err());
        // Another key is a failed request, as it always was.
        let other = pairing.authorize(wifi(90), &hello(99, [9; 16], 0), now);
        assert_eq!(other.err(), Some(HelloStatus::Unauthorized));
    }

    #[test]
    fn wrong_codes_from_any_address_pause_code_pairing_with_a_new_code() {
        let token = [7; 16];
        let mut pairing = Pairing::new(true, token).unwrap();
        let start = Instant::now();
        let first_code = pairing.code();
        for n in 1..CODE_BUDGET as u32 {
            let wrong = wrong_code(&pairing);
            let status = pairing.authorize(wifi(n), &hello(n, [0; 16], wrong), start);
            assert_eq!(status.err(), Some(HelloStatus::Unauthorized));
            // A retransmit is the same guess, and HELLOs without a code
            // aren't guesses.
            let again = pairing.authorize(wifi(n), &hello(n, [0; 16], wrong), start);
            assert_eq!(again.err(), Some(HelloStatus::Unauthorized));
            let no_code = pairing.authorize(wifi(n), &hello(n + 100, [0; 16], 0), start);
            assert_eq!(no_code.err(), Some(HelloStatus::Unauthorized));
        }
        assert_eq!(pairing.code(), first_code);
        assert_eq!(pairing.code_pairing_paused(start), None);
        let last = pairing.authorize(wifi(99), &hello(99, [0; 16], wrong_code(&pairing)), start);
        assert_eq!(last.err(), Some(HelloStatus::RateLimited));
        assert_ne!(pairing.code(), first_code);
        assert_eq!(pairing.code_pairing_paused(start), Some(BUDGET_WINDOW));

        // Paused: even the right code is turned away. Paired iPads, a QR
        // token and USB still connect, and a HELLO without a code still
        // asks for one.
        let later = start + BUDGET_WINDOW - Duration::from_secs(1);
        let code = pairing.code();
        let right = pairing.authorize(wifi(200), &hello(200, [0; 16], code), later);
        assert_eq!(right.err(), Some(HelloStatus::RateLimited));
        assert!(pairing
            .authorize(wifi(201), &hello(201, token, 0), later)
            .is_ok());
        let usb = pairing.authorize(PeerId::usb(1), &hello(202, [0; 16], 0), later);
        assert!(usb.is_ok_and(|grant| grant.new_pairing));
        let ask = pairing.authorize(wifi(203), &hello(203, [0; 16], 0), later);
        assert_eq!(ask.err(), Some(HelloStatus::Unauthorized));
        assert_eq!(pairing.code(), code);

        // The window refills the whole budget, and the new code works.
        let refilled = start + BUDGET_WINDOW;
        assert_eq!(pairing.code_pairing_paused(refilled), None);
        let grant = pairing.authorize(wifi(300), &hello(300, [0; 16], code), refilled);
        assert!(grant.is_ok_and(|grant| grant.used_code && grant.new_pairing));
    }

    /// Browsers' links carry no address, so their wrong codes count as one
    /// source's. Paired browsers and other devices connect meanwhile.
    /// Without v3 no pause is longer than the first, however many there were.
    #[test]
    fn every_pause_for_unsealed_codes_is_the_same() {
        let mut pairing = Pairing::new(true, [7; 16]).unwrap();
        let mut now = Instant::now();
        for round in 0..6 {
            for n in 0..CODE_BUDGET as u32 {
                let n = round * 100 + n;
                let wrong = hello(n + 1, [0; 16], wrong_code(&pairing));
                let _ = pairing.authorize(wifi(n), &wrong, now);
            }
            assert_eq!(pairing.code_pairing_paused(now), Some(BUDGET_WINDOW));
            now += BUDGET_WINDOW;
            assert_eq!(pairing.code_pairing_paused(now), None);
        }
    }

    #[test]
    fn wrong_codes_from_browsers_count_together() {
        let token = [7; 16];
        let mut pairing = Pairing::new(true, token).unwrap();
        let now = Instant::now();
        let mut refusals = Vec::new();
        let log = logged(|| {
            for n in 1..=5 {
                let wrong = hello(n, [0; 16], wrong_code(&pairing));
                refusals.push(pairing.authorize(PeerId::browser(n), &wrong, now).err());
            }
        });
        assert_eq!(refusals[..4], [Some(HelloStatus::Unauthorized); 4]);
        assert_eq!(refusals[4], Some(HelloStatus::RateLimited));
        assert!(log.contains("Pairing from browsers rate limited"), "{log}");
        let right = hello(6, [0; 16], pairing.code());
        assert_eq!(
            pairing.authorize(PeerId::browser(6), &right, now).err(),
            Some(HelloStatus::RateLimited)
        );
        assert!(pairing.authorize(wifi(1), &right, now).is_ok());
        let paired = hello(7, token, 0);
        assert!(pairing.authorize(PeerId::browser(7), &paired, now).is_ok());
        assert!(pairing
            .authorize(PeerId::browser(6), &right, now + WINDOW)
            .is_ok_and(|grant| grant.used_code && grant.new_pairing));
    }

    #[test]
    fn wrong_codes_from_browsers_never_pause_or_change_the_ipads_code() {
        let mut pairing = Pairing::new(true, [7; 16]).unwrap();
        let start = Instant::now();
        let code = pairing.code();
        // Past the limit for a minute, minute after minute.
        for n in 0..60 {
            let at = start + WINDOW * (n / 5);
            let wrong = hello(n, [0; 16], wrong_code(&pairing));
            assert!(pairing.authorize(PeerId::browser(1), &wrong, at).is_err());
        }
        let now = start + WINDOW * 11;
        assert_eq!(pairing.code(), code);
        assert_eq!(pairing.code_pairing_paused(now), None);
        let right = hello(100, [0; 16], code);
        assert_eq!(
            pairing.authorize(PeerId::browser(2), &right, now).err(),
            Some(HelloStatus::RateLimited),
            "browsers wait"
        );
        assert!(pairing
            .authorize(wifi(1), &right, now)
            .is_ok_and(|grant| grant.used_code));
        // And the iPads' wrong codes never pause browsers.
        for n in 0..CODE_BUDGET as u32 {
            let wrong = hello(200 + n, [0; 16], wrong_code(&pairing));
            assert!(pairing.authorize(wifi(10 + n), &wrong, now).is_err());
        }
        assert!(pairing.code_pairing_paused(now).is_some());
        let later = now + BUDGET_WINDOW - Duration::from_secs(1);
        let right = hello(300, [0; 16], pairing.code());
        assert!(pairing.authorize(PeerId::browser(3), &right, later).is_ok());
    }

    #[test]
    fn a_browser_needs_pairing_turned_on() {
        let mut pairing = Pairing::new(false, [7; 16]).unwrap();
        let now = Instant::now();
        assert!(pairing
            .authorize(wifi(1), &hello(1, [0; 16], 0), now)
            .is_ok());
        let code = pairing.code();
        for asking in [
            hello(2, [0; 16], 0),
            hello(3, [0; 16], code),
            hello(4, [7; 16], 0),
        ] {
            assert_eq!(
                pairing.authorize(PeerId::browser(1), &asking, now).err(),
                Some(HelloStatus::Unauthorized)
            );
        }
        pairing.configure(true, [7; 16]);
        let right = hello(5, [0; 16], code);
        assert!(pairing.authorize(PeerId::browser(1), &right, now).is_ok());
    }

    #[test]
    fn resuming_from_the_pc_refills_the_budget_with_a_new_code() {
        let mut pairing = Pairing::new(true, [7; 16]).unwrap();
        let now = Instant::now();
        for n in 0..CODE_BUDGET as u32 {
            let _ = pairing.authorize(wifi(n), &hello(n, [0; 16], wrong_code(&pairing)), now);
        }
        assert!(pairing.code_pairing_paused(now).is_some());
        let paused_code = pairing.code();
        pairing.resume_code_pairing().unwrap();
        assert_eq!(pairing.code_pairing_paused(now), None);
        assert_ne!(pairing.code(), paused_code);
        for n in 0..CODE_BUDGET as u32 - 1 {
            let wrong = wrong_code(&pairing);
            let status = pairing.authorize(wifi(n), &hello(100 + n, [0; 16], wrong), now);
            assert_eq!(status.err(), Some(HelloStatus::Unauthorized));
        }
        let code = pairing.code();
        assert!(pairing
            .authorize(wifi(500), &hello(500, [0; 16], code), now)
            .is_ok());
    }

    #[test]
    fn resuming_from_the_pc_lifts_address_limits_so_the_new_code_pairs_at_once() {
        let mut pairing = Pairing::new(true, [7; 16]).unwrap();
        let now = Instant::now();
        let user = wifi(1);
        for n in 0..5 {
            let _ = pairing.authorize(user, &hello(n, [0; 16], wrong_code(&pairing)), now);
        }
        for n in 5..10 {
            let _ = pairing.authorize(wifi(n), &hello(n, [0; 16], wrong_code(&pairing)), now);
        }
        assert!(pairing.code_pairing_paused(now).is_some());
        pairing.resume_code_pairing().unwrap();
        let code = pairing.code();
        let grant = pairing.authorize(user, &hello(100, [0; 16], code), now);
        assert!(grant.is_ok_and(|grant| grant.used_code && grant.new_pairing));
    }

    #[test]
    fn wrong_codes_older_than_the_window_leave_the_budget() {
        let mut pairing = Pairing::new(true, [7; 16]).unwrap();
        let start = Instant::now();
        let guess = |pairing: &mut Pairing, n: u32, at: Instant| {
            let wrong = wrong_code(pairing);
            pairing.authorize(wifi(n), &hello(n, [0; 16], wrong), at)
        };
        for n in 0..CODE_BUDGET as u32 - 1 {
            assert!(guess(&mut pairing, n, start).is_err());
        }
        // A window later the first nine have aged out.
        let later = start + BUDGET_WINDOW;
        for n in 0..CODE_BUDGET as u32 - 1 {
            assert_eq!(
                guess(&mut pairing, 100 + n, later).err(),
                Some(HelloStatus::Unauthorized)
            );
        }
        assert_eq!(pairing.code_pairing_paused(later), None);
        assert_eq!(
            guess(&mut pairing, 200, later).err(),
            Some(HelloStatus::RateLimited)
        );
    }

    #[test]
    fn a_sealed_code_counts_only_while_the_window_shows_it() {
        let mut pairing = Pairing::new(true, [7; 16]).unwrap();
        pairing.turn_private();
        let now = Instant::now();
        assert!(pairing.code_for(wifi(1), now).is_ok(), "there is no window");
        pairing.has_window();
        assert_eq!(pairing.code_for(wifi(1), now), Err(Refusal::NotShown));
        pairing.code_is_shown(now);
        let last = now + CODE_SHOWN - Duration::from_millis(1);
        assert_eq!(pairing.code_for(wifi(1), last), Ok(pairing.code()));
        let over = pairing.code_for(wifi(1), now + CODE_SHOWN);
        assert_eq!(over, Err(Refusal::NotShown));
        // The next code hasn't been shown yet.
        pairing.rotate_code().unwrap();
        assert_eq!(pairing.code_for(wifi(1), now), Err(Refusal::NotShown));
    }

    #[test]
    fn the_pauses_for_sealed_codes_get_longer_until_a_device_pairs() {
        let mut pairing = Pairing::new(true, [7; 16]).unwrap();
        pairing.turn_private();
        let mut now = Instant::now();
        let mut n = 0u32;
        let mut pause = |pairing: &mut Pairing| {
            for _ in 0..CODE_BUDGET {
                assert_eq!(pairing.code_pairing_paused(now), None);
                n += 1;
                let mut nonce = [0; 16];
                nonce[..4].copy_from_slice(&n.to_le_bytes());
                pairing.wrong_code(wifi(n), nonce, now);
            }
            assert_eq!(pairing.code_for(wifi(n + 1), now), Err(Refusal::Paused));
            let left = pairing.code_pairing_paused(now).unwrap();
            now += left;
            left.as_secs() / BUDGET_WINDOW.as_secs()
        };
        assert_eq!([(); 3].map(|()| pause(&mut pairing)), [1, 2, 4]);
        pairing.paired(NewPairing {
            name: "iPad".into(),
            slot: None,
        });
        assert_eq!([(); 2].map(|()| pause(&mut pairing)), [1, 2]);
    }

    #[test]
    fn token_parser_and_generated_credentials() {
        let token = new_token().unwrap();
        assert_eq!(parse_token(&token_hex(&token)), Some(token));
        assert_eq!(parse_token(&token_hex(&token).to_uppercase()), Some(token));
        for bad in [
            "",
            "00",
            "00000000000000000000000000000000",
            "gggggggggggggggggggggggggggggggg",
            "éééééééééééééééé",
        ] {
            assert!(parse_token(bad).is_none());
        }
        let mut pairing = Pairing::new(true, token).unwrap();
        let code = pairing.code();
        assert!((1..=999_999).contains(&code));
        pairing.regenerate_token().unwrap();
        assert_ne!(pairing.token(), token);
        assert_ne!(pairing.code(), code);
    }

    #[test]
    fn failures_are_per_ip_and_bans_expire_without_extension() {
        let mut limiter = RateLimiter::default();
        let ip = address("192.0.2.1");
        let other = address("192.0.2.2");
        let start = Instant::now();
        for second in 0..4 {
            assert!(!limiter.fail(
                ip,
                guess(second as u32),
                start + Duration::from_secs(second)
            ));
        }
        assert!(!limiter.blocked(ip, start + Duration::from_secs(4)));
        assert!(limiter.fail(ip, guess(4), start + Duration::from_secs(4)));
        assert!(!limiter.blocked(other, start + Duration::from_secs(5)));
        assert!(limiter.blocked(ip, start + Duration::from_secs(63)));
        assert!(!limiter.fail(ip, guess(5), start + Duration::from_secs(63)));
        assert!(!limiter.blocked(ip, start + Duration::from_secs(64)));
        for n in 0..4 {
            assert!(!limiter.fail(ip, guess(n), start + Duration::from_secs(64)));
        }
        assert!(limiter.fail(ip, guess(4), start + Duration::from_secs(64)));
    }

    #[test]
    fn unexpired_limits_survive_address_flood_and_partial_windows_expire() {
        let mut limiter = RateLimiter::default();
        let start = Instant::now();
        let ip = address("192.0.2.1");
        for n in 0..5 {
            limiter.fail(ip, guess(n), start);
        }
        for n in 0..1024 {
            limiter.fail(
                Source::Address(IpAddr::V6(std::net::Ipv6Addr::from(n))),
                guess(n as u32),
                start,
            );
        }
        assert_eq!(limiter.entries.len(), MAX_IPS);
        assert!(limiter.blocked(ip, start));
        assert!(limiter.blocked(address("198.51.100.1"), start));
        let later = start + WINDOW;
        assert!(!limiter.blocked(ip, later));
        assert_eq!(limiter.entries.len(), 0);
        for n in 0..4 {
            assert!(!limiter.fail(ip, guess(n), later));
        }
        assert!(!limiter.fail(ip, guess(4), later + WINDOW));
    }
}
