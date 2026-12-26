//! Pairing for the hosted viewer. A fresh CPace exchange sets the PSK for
//! v3's Noise handshake. Its two payloads are the complete WebRTC descriptions,
//! including the certificates WebRTC will check on this connection.
use super::cpace::{generator, transcript, Share};
use super::handshake::builder;
use super::pairing::hkdf32;
use super::{lv_cat, Id16, Key32, Random, SystemRandom, Zeroizing};
use snow::HandshakeState;

const LABEL: &[u8] = b"EternalMonitor browser v1";
pub const MAX_DESCRIPTION: usize = 32 * 1024;
const NOISE_OVERHEAD: usize = 48;

fn nonce() -> Id16 {
    let mut n = [0; 16];
    SystemRandom::default().fill(&mut n);
    n
}

struct Exchange {
    sid: Vec<u8>,
    context: Vec<u8>,
    share: Share,
}

impl Exchange {
    fn new(room: &str, secret: &[u8], a: &Id16, b: &Id16) -> Self {
        let context = lv_cat(&[LABEL, room.as_bytes()]);
        let sid = lv_cat(&[a, b]);
        let base = generator(secret, &context, &sid);
        let share = Share::new(&base, &mut SystemRandom::default());
        Self {
            sid,
            context,
            share,
        }
    }

    fn agree(self, point: &[u8], initiator: bool) -> Option<HandshakeState> {
        let theirs = point.try_into().ok()?;
        let ours = &self.share.point;
        let (a, b) = if initiator {
            (ours, theirs)
        } else {
            (theirs, ours)
        };
        let said = transcript(a, b"browser", b, b"host");
        let isk = self.share.isk(theirs, &self.sid, &said)?;
        let psk = hkdf32(super::code::CODE_PSK_SALT, &isk[..], b"browser");
        let prologue = lv_cat(&[&self.context, &self.sid, &said]);
        let handshake = builder(&psk, &prologue);
        if initiator {
            handshake.build_initiator().ok()
        } else {
            handshake.build_responder().ok()
        }
    }
}

fn write(noise: &mut HandshakeState, description: &[u8]) -> Option<Vec<u8>> {
    if description.is_empty() || description.len() > MAX_DESCRIPTION {
        return None;
    }
    let mut output = vec![0; description.len() + NOISE_OVERHEAD];
    let len = noise.write_message(description, &mut output).ok()?;
    output.truncate(len);
    Some(output)
}

fn read(noise: &mut HandshakeState, message: &[u8]) -> Option<Vec<u8>> {
    if !(NOISE_OVERHEAD + 1..=MAX_DESCRIPTION + NOISE_OVERHEAD).contains(&message.len()) {
        return None;
    }
    let mut output = vec![0; message.len()];
    let len = noise.read_message(message, &mut output).ok()?;
    output.truncate(len);
    Some(output)
}

pub struct Client {
    room: String,
    secret: Option<Zeroizing<Vec<u8>>>,
    nonce: Id16,
    exchange: Option<Exchange>,
    noise: Option<HandshakeState>,
}

impl Client {
    pub fn new(room: &str, secret: &[u8]) -> Self {
        Self {
            room: room.into(),
            secret: Some(Zeroizing::new(secret.to_vec())),
            nonce: nonce(),
            exchange: None,
            noise: None,
        }
    }

    pub fn nonce(&self) -> Id16 {
        self.nonce
    }

    pub fn share(&mut self, challenge: &[u8]) -> Option<Key32> {
        let exchange = Exchange::new(
            &self.room,
            &self.secret.take()?,
            &self.nonce,
            challenge.try_into().ok()?,
        );
        let point = exchange.share.point;
        self.exchange = Some(exchange);
        Some(point)
    }

    pub fn offer(&mut self, point: &[u8], sdp: &[u8]) -> Option<Vec<u8>> {
        let mut noise = self.exchange.take()?.agree(point, true)?;
        let offer = write(&mut noise, sdp)?;
        self.noise = Some(noise);
        Some(offer)
    }

    pub fn answer(&mut self, message: &[u8]) -> Option<Vec<u8>> {
        read(&mut self.noise.take()?, message)
    }
}

pub struct Host {
    nonce: Id16,
    browser: Id16,
}

impl Host {
    pub fn new(browser: &[u8]) -> Option<Self> {
        Some(Self {
            nonce: nonce(),
            browser: browser.try_into().ok()?,
        })
    }

    pub fn nonce(&self) -> Id16 {
        self.nonce
    }

    pub fn share(self, room: &str, secret: &[u8], point: &[u8]) -> Option<(Key32, Waiting)> {
        let exchange = Exchange::new(room, secret, &self.browser, &self.nonce);
        let ours = exchange.share.point;
        Some((ours, Waiting(exchange.agree(point, false)?)))
    }
}

pub struct Waiting(HandshakeState);
pub struct Answer(HandshakeState);

impl Waiting {
    pub fn open(mut self, message: &[u8]) -> Option<(Vec<u8>, Answer)> {
        let sdp = read(&mut self.0, message)?;
        Some((sdp, Answer(self.0)))
    }
}

impl Answer {
    pub fn seal(mut self, sdp: &[u8]) -> Option<Vec<u8>> {
        write(&mut self.0, sdp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exchange(code: &[u8]) -> (Client, Waiting, Vec<u8>) {
        let mut page = Client::new("test", code);
        let host = Host::new(&page.nonce()).unwrap();
        let a = page.share(&host.nonce()).unwrap();
        let (b, waiting) = host.share("test", b"012345", &a).unwrap();
        let offer = page.offer(&b, b"offer with browser fingerprint").unwrap();
        (page, waiting, offer)
    }

    #[test]
    fn both_descriptions_belong_to_one_connection() {
        let (mut page, host, offer) = exchange(b"012345");
        let (sdp, answer) = host.open(&offer).unwrap();
        assert_eq!(sdp, b"offer with browser fingerprint");
        let sealed = answer.seal(b"answer with host fingerprint").unwrap();
        assert_eq!(
            page.answer(&sealed).unwrap(),
            b"answer with host fingerprint"
        );
        assert!(page.answer(&sealed).is_none());
        let (mut other, next, _) = exchange(b"012345");
        assert!(next.open(&offer).is_none());
        assert!(other.answer(&sealed).is_none());
    }

    #[test]
    fn a_code_must_match_and_the_description_must_arrive_intact() {
        let (_, host, offer) = exchange(b"012346");
        assert!(host.open(&offer).is_none());
        let (_, host, mut offer) = exchange(b"012345");
        *offer.last_mut().unwrap() ^= 1;
        assert!(host.open(&offer).is_none());
    }
}
