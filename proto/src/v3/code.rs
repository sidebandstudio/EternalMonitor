//! Pairing with the six digits on the host's screen. The two sides first
//! agree on a secret from them ([`super::cpace`]); with it they pair exactly
//! as with a QR code ([`super::pairing`]).
//!
//! ```text
//! iPad → host   Ask::Who       is there a host with v3?
//! host → iPad   Answer::Here   host_id, version, a cookie for the address
//! iPad → host   Ask::Share     the cookie, slot_id, version, Ya
//! host → iPad   Answer::Share  nonce_r, Yb
//! iPad → host   pairing message 1, method "code", as after a QR code
//! ```
//!
//! Every ask carries the iPad's nonce, and every answer gives it back. A host
//! without v3 drops the first ask as an unknown type.
//!
//! [`Ask::Known`] is apart from that: an iPad with a key asks it beside every
//! IDENTIFY, which only a host that has the key answers. One that is there
//! and doesn't have it says so here. A wrong code shows when
//! pairing message 1 can't be read: the host says so ([`Answer::Refused`]),
//! and that exchange is over.
//!
//! CPace's inputs: the six ASCII digits; `CI` is `lv_cat("ipad:" ‖ slot_id,
//! "host:" ‖ host_id)`; `sid` is the iPad's nonce followed by the host's
//! cookie, so both sides put in something the other can't choose or foresee;
//! `ADa` is `lv_cat(iPad version, "code", [3])` and `ADb` `lv_cat(host
//! version, nonce_r)`. The secret is HKDF-SHA-256 with salt `"EM v3 cpace psk"`, IKM the ISK and info
//! `"pair"`.

use std::time::Duration;

use super::cookie::{CookieJar, CookieMode, COOKIE_LEN};
use super::cpace::{generator, transcript, Share};
use super::host::{PeerAddr, SourceLimiter};
use super::pairing::{hkdf32, Invitation, PairCredentials, PairOutput, PairingConfig, PairingHost};
use super::wire::{self, PairMethod, Reader};
use super::{
    lv_cat, Id16, Key32, Random, SystemRandom, Zeroizing, CODE_ANSWER_TYPE, CODE_ASK_TYPE,
    PROTOCOL_VERSION,
};
use crate::v2::WireError;

/// HKDF salt of the secret.
pub const CODE_PSK_SALT: &[u8] = b"EM v3 cpace psk";
/// How long the iPad has from [`Ask::Share`] to pairing message 1.
pub const EXCHANGE_LIFETIME: Duration = Duration::from_secs(10);
/// Exchanges a host has open at once, one for each source, oldest first.
const MAX_EXCHANGES: usize = 16;
/// Exchanges per second from one source.
const EXCHANGES_PER_SECOND: u32 = 5;
/// The body of [`Ask::Who`]: as long as the longest answer to it.
const WHO_SIZE: usize = 1 + 16 + 16 + COOKIE_LEN + 1 + wire::MAX_VERSION_LEN;

/// iPad → host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Who {
        nonce: Id16,
    },
    Share {
        nonce: Id16,
        cookie: [u8; COOKIE_LEN],
        slot_id: Id16,
        ipad_version: String,
        point: Key32,
    },
    /// Whether the host has the key of `dev_id`. It answers [`Answer::Here`]
    /// only if it knows that it doesn't.
    Known {
        nonce: Id16,
        dev_id: Id16,
    },
}

/// Host → iPad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Here {
        nonce: Id16,
        host_id: Id16,
        cookie: [u8; COOKIE_LEN],
        host_version: String,
    },
    Share {
        nonce: Id16,
        nonce_r: Id16,
        point: Key32,
    },
    Refused {
        nonce: Id16,
        why: Refusal,
    },
}

/// Why no pairing comes of a code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Refusal {
    /// It isn't the one the host shows.
    Wrong = 1,
    /// Too many wrong ones: none is taken for a while.
    Paused = 2,
    /// The host can't pair now.
    Closed = 3,
}

fn put_version(out: &mut Vec<u8>, version: &str) {
    assert!(wire::valid_version(version));
    out.push(version.len() as u8);
    out.extend_from_slice(version.as_bytes());
}

fn end(r: &mut Reader<'_>) -> Result<(), WireError> {
    if r.rest().is_empty() {
        Ok(())
    } else {
        Err(WireError::LengthMismatch)
    }
}

impl Ask {
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(WHO_SIZE + 32);
        match self {
            Self::Who { nonce } => {
                body.push(1);
                body.extend_from_slice(nonce);
                body.resize(WHO_SIZE, 0);
            }
            Self::Share {
                nonce,
                cookie,
                slot_id,
                ipad_version,
                point,
            } => {
                body.push(2);
                body.extend_from_slice(nonce);
                body.extend_from_slice(cookie);
                body.extend_from_slice(slot_id);
                put_version(&mut body, ipad_version);
                body.extend_from_slice(point);
            }
            Self::Known { nonce, dev_id } => {
                body.push(3);
                body.extend_from_slice(nonce);
                body.extend_from_slice(dev_id);
                body.resize(WHO_SIZE, 0);
            }
        }
        wire::encode_plain(CODE_ASK_TYPE, &body)
    }

    pub fn parse(datagram: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(wire::parse_plain(datagram, CODE_ASK_TYPE)?);
        let kind = r.u8()?;
        let nonce = r.array16()?;
        let ask = match kind {
            1 => {
                r.take(WHO_SIZE - 17)?;
                Self::Who { nonce }
            }
            2 => Self::Share {
                nonce,
                cookie: r.array16()?,
                slot_id: r.array16()?,
                ipad_version: r.version()?.to_string(),
                point: r.array32()?,
            },
            3 => {
                let dev_id = r.array16()?;
                r.take(WHO_SIZE - 33)?;
                Self::Known { nonce, dev_id }
            }
            _ => return Err(WireError::InvalidField("code_ask")),
        };
        end(&mut r)?;
        Ok(ask)
    }
}

impl Answer {
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::with_capacity(WHO_SIZE);
        match self {
            Self::Here {
                nonce,
                host_id,
                cookie,
                host_version,
            } => {
                body.push(1);
                body.extend_from_slice(nonce);
                body.extend_from_slice(host_id);
                body.extend_from_slice(cookie);
                put_version(&mut body, host_version);
            }
            Self::Share {
                nonce,
                nonce_r,
                point,
            } => {
                body.push(2);
                body.extend_from_slice(nonce);
                body.extend_from_slice(nonce_r);
                body.extend_from_slice(point);
            }
            Self::Refused { nonce, why } => {
                body.push(3);
                body.extend_from_slice(nonce);
                body.push(*why as u8);
            }
        }
        wire::encode_plain(CODE_ANSWER_TYPE, &body)
    }

    pub fn parse(datagram: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(wire::parse_plain(datagram, CODE_ANSWER_TYPE)?);
        let kind = r.u8()?;
        let nonce = r.array16()?;
        let answer = match kind {
            1 => Self::Here {
                nonce,
                host_id: r.array16()?,
                cookie: r.array16()?,
                host_version: r.version()?.to_string(),
            },
            2 => Self::Share {
                nonce,
                nonce_r: r.array16()?,
                point: r.array32()?,
            },
            3 => Self::Refused {
                nonce,
                why: match r.u8()? {
                    1 => Refusal::Wrong,
                    2 => Refusal::Paused,
                    3 => Refusal::Closed,
                    _ => return Err(WireError::InvalidField("code_refusal")),
                },
            },
            _ => return Err(WireError::InvalidField("code_answer")),
        };
        end(&mut r)?;
        Ok(answer)
    }

    fn nonce(&self) -> &Id16 {
        match self {
            Self::Here { nonce, .. } | Self::Share { nonce, .. } | Self::Refused { nonce, .. } => {
                nonce
            }
        }
    }
}

/// The exchange's `sid`.
fn session_id(nonce: &Id16, cookie: &[u8; COOKIE_LEN]) -> [u8; 32] {
    let mut sid = [0; 32];
    sid[..16].copy_from_slice(nonce);
    sid[16..].copy_from_slice(cookie);
    sid
}

/// What both sides know once the host answered [`Ask::Who`].
struct Parties<'a> {
    sid: &'a [u8; 32],
    slot_id: &'a Id16,
    host_id: &'a Id16,
    ipad_version: &'a str,
    host_version: &'a str,
}

impl Parties<'_> {
    fn generator(&self, code: u32) -> Zeroizing<Key32> {
        let digits = Zeroizing::new(format!("{code:06}"));
        let ipad = [b"ipad:".as_slice(), self.slot_id].concat();
        let host = [b"host:".as_slice(), self.host_id].concat();
        generator(digits.as_bytes(), &lv_cat(&[&ipad, &host]), self.sid)
    }

    fn transcript(&self, ya: &Key32, yb: &Key32, nonce_r: &Id16) -> Vec<u8> {
        let version = self.ipad_version.as_bytes();
        let ada = lv_cat(&[version, b"code", &[PROTOCOL_VERSION]]);
        let adb = lv_cat(&[self.host_version.as_bytes(), nonce_r]);
        transcript(ya, &ada, yb, &adb)
    }

    fn secret(&self, isk: &[u8; 64]) -> Zeroizing<Key32> {
        hkdf32(CODE_PSK_SALT, isk, b"pair")
    }
}

/// How an exchange stands.
enum Step {
    Agreed {
        /// The one the host showed when it began.
        code: u32,
        nonce_r: Id16,
        secret: Zeroizing<Key32>,
    },
    Refused(Refusal),
}

struct Exchange<A> {
    from: A,
    nonce: Id16,
    slot_id: Id16,
    /// The iPad's [`Ask::Share`] and the answer it got, for its retries.
    ask: Ask,
    answer: Vec<u8>,
    step: Step,
    until: Duration,
}

/// What [`CodeHost::handle_msg1`] made of a pairing message 1.
pub struct Heard<A> {
    pub out: Vec<PairOutput<A>>,
    /// The code was wrong, with the random part the host gave this one
    /// exchange: the iPad's own may come again.
    pub wrong: Option<Id16>,
}

/// The host's side, sans-IO like [`PairingHost`]. The caller has the code and
/// counts the wrong ones: it passes the code while it takes one, and why not
/// otherwise.
pub struct CodeHost<A: PeerAddr> {
    /// The pairing after an exchange.
    pub pairing: PairingHost<A>,
    host_id: Id16,
    host_version: String,
    rng: Box<dyn Random + Send>,
    cookies: CookieJar,
    per_source: SourceLimiter<A::Bucket>,
    exchanges: Vec<Exchange<A>>,
}

impl<A: PeerAddr> CodeHost<A> {
    pub fn new(
        config: PairingConfig,
        host_id: Id16,
        host_version: &str,
        mut rng: Box<dyn Random + Send>,
    ) -> Self {
        let config = PairingConfig {
            method: PairMethod::Code,
            // Every exchange before it had one.
            cookies: CookieMode::Off,
            ..config
        };
        let pairing_rng = Box::new(SystemRandom::default());
        Self {
            pairing: PairingHost::new(config, host_id, host_version, "", pairing_rng),
            host_id,
            host_version: host_version.to_string(),
            cookies: CookieJar::new(Duration::ZERO, rng.as_mut()),
            rng,
            per_source: SourceLimiter::new(EXCHANGES_PER_SECOND),
            exchanges: Vec::new(),
        }
    }

    /// The answer to an iPad's ask, if it gets one. The caller drops an
    /// [`Ask::Known`] about a key it has.
    pub fn answer(
        &mut self,
        now: Duration,
        from: &A,
        ask: Ask,
        code: Result<u32, Refusal>,
    ) -> Option<Vec<u8>> {
        let (Ask::Who { nonce } | Ask::Share { nonce, .. } | Ask::Known { nonce, .. }) = ask;
        let binding = [b"code".as_slice(), &nonce, &from.cookie_input()].concat();
        let Ask::Share {
            cookie,
            slot_id,
            ipad_version,
            point,
            ..
        } = &ask
        else {
            let here = Answer::Here {
                nonce,
                host_id: self.host_id,
                cookie: self.cookies.issue(now, &binding, self.rng.as_mut()),
                host_version: self.host_version.clone(),
            };
            return Some(here.encode());
        };
        if !self
            .cookies
            .issued(now, &binding, cookie, self.rng.as_mut())
        {
            return None;
        }
        self.exchanges.retain(|e| now < e.until);
        if let Some(open) = self.exchanges.iter().find(|e| e.from == *from) {
            if open.ask == ask {
                return Some(open.answer.clone());
            }
        }
        let bucket = from.rate_bucket();
        if !self.per_source.allow(now, &bucket) {
            return None;
        }
        let code = match code {
            Ok(code) => code,
            Err(why) => return Some(Answer::Refused { nonce, why }.encode()),
        };
        // A new one takes the place of the last from its address, and with
        // no place left, of the one that has waited longest.
        self.exchanges.retain(|e| e.from.rate_bucket() != bucket);
        if self.exchanges.len() == MAX_EXCHANGES {
            self.exchanges.remove(0);
        }
        let sid = session_id(&nonce, cookie);
        let parties = Parties {
            sid: &sid,
            slot_id,
            host_id: &self.host_id,
            ipad_version,
            host_version: &self.host_version,
        };
        let share = Share::new(&parties.generator(code), self.rng.as_mut());
        let mut nonce_r = [0; 16];
        self.rng.fill(&mut nonce_r);
        let ours = share.point;
        let said = parties.transcript(point, &ours, &nonce_r);
        let secret = parties.secret(&*share.isk(point, &sid, &said)?);
        let answer = Answer::Share {
            nonce,
            nonce_r,
            point: ours,
        }
        .encode();
        self.exchanges.push(Exchange {
            from: from.clone(),
            nonce,
            slot_id: *slot_id,
            answer: answer.clone(),
            step: Step::Agreed {
                code,
                nonce_r,
                secret,
            },
            until: now + EXCHANGE_LIFETIME,
            ask,
        });
        Some(answer)
    }

    /// Handles a pairing message 1 with method "code".
    pub fn handle_msg1(
        &mut self,
        now: Duration,
        from: &A,
        datagram: &[u8],
        code: Result<u32, Refusal>,
        creds: &dyn PairCredentials,
    ) -> Heard<A> {
        let mut heard = Heard {
            out: Vec::new(),
            wrong: None,
        };
        let Ok(pair1) = wire::parse_pair1(PairMethod::Code, datagram) else {
            return heard;
        };
        let open = |e: &Exchange<A>| now < e.until && e.from == *from && e.slot_id == pair1.slot_id;
        let Some(at) = self.exchanges.iter().position(open) else {
            // A retry in a pairing that began.
            heard.out = self.pairing.handle_datagram(now, from, datagram, creds);
            return heard;
        };
        let exchange = &mut self.exchanges[at];
        if let Step::Agreed {
            code: agreed,
            nonce_r,
            secret,
        } = &exchange.step
        {
            if self.pairing.in_flight(now) {
                // Another iPad's comes first. This one asks again.
                return heard;
            }
            let why = match code {
                Err(why) => why,
                // The host shows another by now.
                Ok(code) if code != *agreed => Refusal::Wrong,
                Ok(_) => {
                    self.pairing
                        .open_with(now + EXCHANGE_LIFETIME, secret.clone(), *nonce_r);
                    heard.out = self.pairing.handle_datagram(now, from, datagram, creds);
                    if self.pairing.in_flight(now) {
                        self.exchanges.remove(at);
                        return heard;
                    }
                    // One try for each exchange.
                    self.pairing.close();
                    heard.out.clear();
                    heard.wrong = Some(*nonce_r);
                    Refusal::Wrong
                }
            };
            exchange.step = Step::Refused(why);
        }
        if let Step::Refused(why) = exchange.step {
            let nonce = exchange.nonce;
            heard.out.push(PairOutput::Send {
                to: from.clone(),
                datagram: Answer::Refused { nonce, why }.encode(),
            });
        }
        heard
    }

    /// Ends every exchange, and the pairing after one, without an answer.
    pub fn clear(&mut self) {
        self.exchanges.clear();
        self.pairing.close();
        self.pairing.abandon();
    }

    /// Runs the timers.
    pub fn poll(&mut self, now: Duration) {
        self.exchanges.retain(|e| now < e.until);
        self.per_source.prune(now);
        self.pairing.poll(now);
    }
}

/// What the iPad does next.
pub enum CodeEvent {
    Send(Vec<u8>),
    /// Pair with this.
    Agreed(Invitation),
    Refused(Refusal),
}

/// The iPad's side up to the pairing: the reference for the Swift one, and
/// the counterpart in tests. Its caller sends [`ask`](Self::ask) again until
/// something comes.
pub struct CodeClient {
    code: u32,
    nonce: Id16,
    version: String,
    ask: Ask,
    sharing: Option<Sharing>,
}

struct Sharing {
    share: Share,
    sid: [u8; 32],
    slot_id: Id16,
    host_id: Id16,
    host_version: String,
}

impl CodeClient {
    pub fn new(code: u32, version: &str, rng: &mut dyn Random) -> Self {
        let mut nonce = [0; 16];
        rng.fill(&mut nonce);
        Self {
            code,
            nonce,
            version: version.to_string(),
            ask: Ask::Who { nonce },
            sharing: None,
        }
    }

    /// What it asks now.
    pub fn ask(&self) -> Vec<u8> {
        self.ask.encode()
    }

    /// `slot_id` is the iPad's place on the host with that id.
    pub fn handle(
        &mut self,
        datagram: &[u8],
        slot_id: impl FnOnce(&Id16) -> Id16,
        rng: &mut dyn Random,
    ) -> Option<CodeEvent> {
        let answer = Answer::parse(datagram).ok()?;
        if *answer.nonce() != self.nonce {
            return None;
        }
        match answer {
            Answer::Here {
                host_id,
                cookie,
                host_version,
                ..
            } if self.sharing.is_none() => {
                let slot_id = slot_id(&host_id);
                let sid = session_id(&self.nonce, &cookie);
                let generator = Parties {
                    sid: &sid,
                    slot_id: &slot_id,
                    host_id: &host_id,
                    ipad_version: &self.version,
                    host_version: &host_version,
                }
                .generator(self.code);
                let share = Share::new(&generator, rng);
                self.ask = Ask::Share {
                    nonce: self.nonce,
                    cookie,
                    slot_id,
                    ipad_version: self.version.clone(),
                    point: share.point,
                };
                self.sharing = Some(Sharing {
                    share,
                    sid,
                    slot_id,
                    host_id,
                    host_version,
                });
                Some(CodeEvent::Send(self.ask()))
            }
            Answer::Share { nonce_r, point, .. } => {
                let sharing = self.sharing.take()?;
                let parties = Parties {
                    sid: &sharing.sid,
                    slot_id: &sharing.slot_id,
                    host_id: &sharing.host_id,
                    ipad_version: &self.version,
                    host_version: &sharing.host_version,
                };
                let said = parties.transcript(&sharing.share.point, &point, &nonce_r);
                let isk = sharing.share.isk(&point, &sharing.sid, &said)?;
                Some(CodeEvent::Agreed(Invitation {
                    method: PairMethod::Code,
                    host_id: sharing.host_id,
                    nonce_r,
                    secret: parties.secret(&isk),
                    host_version: sharing.host_version.clone(),
                }))
            }
            Answer::Refused { why, .. } => Some(CodeEvent::Refused(why)),
            Answer::Here { .. } => None,
        }
    }
}

#[cfg(test)]
mod golden;
#[cfg(test)]
mod tests;
