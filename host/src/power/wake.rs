//! Read-only wake information for a paired device. A query can take
//! seconds. Run one at a time, away from the session and the renderer.
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

#[cfg(windows)]
mod native;

use crate::transport::{link::PeerId, session::Session};
use eternal_wire::v2::control::{ControlMessage, Wake};

/// Check and encode under the same session lock. The normal send path
/// seals control datagrams with this session id or drops them if it ended.
pub(crate) fn packet(session: &mut Session, facts: Wake) -> Option<(PeerId, Vec<u8>)> {
    if !session.requested_wake() {
        return None;
    }
    session.encode_for_client(&ControlMessage::Wake(facts))
}

fn facts_for(peer: PeerId, cards: &[Wake]) -> Wake {
    let remote = peer.addr.and_then(|address| match address.ip() {
        std::net::IpAddr::V4(ip) => Some(ip),
        _ => None,
    });
    best(cards, peer.local_ip, remote)
}

fn best(cards: &[Wake], local: Option<Ipv4Addr>, remote: Option<Ipv4Addr>) -> Wake {
    cards
        .iter()
        .copied()
        .max_by_key(|card| {
            let ip = Ipv4Addr::from(card.ipv4);
            let mask = u32::MAX << (32 - card.prefix);
            let nearby = remote.is_some_and(|peer| (u32::from(peer) ^ u32::from(ip)) & mask == 0);
            (nearby, Some(ip) == local, card.armed && card.sleep)
        })
        .unwrap_or_default()
}

fn card(ipv4: [u8; 4], prefix: u8, mac: [u8; 6], armed: bool, sleep: bool) -> Option<Wake> {
    if !Ipv4Addr::from(ipv4).is_private()
        || !(1..=30).contains(&prefix)
        || mac == [0; 6]
        || mac[0] & 1 != 0
    {
        return None;
    }
    Some(Wake {
        armed,
        sleep,
        prefix,
        ipv4,
        mac,
    })
}

#[derive(Default)]
struct Cache {
    read: Option<(Instant, Vec<Wake>)>,
    changed: Option<Instant>,
    busy: bool,
    sent: Option<(Instant, u32, PeerId, Wake)>,
}

impl Cache {
    fn invalidate(&mut self, now: Instant) {
        self.changed = Some(now);
        self.read = None;
    }

    /// A single switch between networks can add and remove several
    /// addresses. Wait for the last change before starting a query.
    fn start(&mut self, now: Instant) -> bool {
        if self.busy
            || self
                .changed
                .is_some_and(|at| now.duration_since(at) < Duration::from_secs(3))
            || self
                .read
                .as_ref()
                .is_some_and(|(at, _)| now.duration_since(*at) < Duration::from_secs(30 * 60))
        {
            return false;
        }
        self.changed = None;
        self.busy = true;
        true
    }

    fn finish(&mut self, now: Instant, cards: Vec<Wake>) {
        if self.changed.is_none() {
            self.read = Some((now, cards));
        }
        self.busy = false;
    }

    /// One copy for a new session or changed facts. Repeat occasionally
    /// because a datagram can get lost.
    fn outgoing(&mut self, now: Instant, id: u32, peer: PeerId) -> Option<Wake> {
        let facts = facts_for(peer, &self.read.as_ref()?.1);
        if self.sent.is_some_and(|(at, last_id, last_peer, last)| {
            id == last_id
                && peer == last_peer
                && facts == last
                && now.duration_since(at) < Duration::from_secs(30)
        }) {
            return None;
        }
        self.sent = Some((now, id, peer, facts));
        Some(facts)
    }
}

#[cfg(windows)]
static CACHE: std::sync::LazyLock<parking_lot::Mutex<Cache>> =
    std::sync::LazyLock::new(Default::default);

#[cfg(windows)]
pub(crate) fn invalidate() {
    CACHE.lock().invalidate(Instant::now());
}

#[cfg(windows)]
pub(crate) fn current(shared: &crate::control::SharedControl) -> Option<(PeerId, Vec<u8>)> {
    let (id, peer) = {
        let session = shared.session.lock();
        if !session.requested_wake() {
            return None;
        }
        (session.v3_session_id()?, session.peer()?)
    };
    let now = Instant::now();
    let (refresh, facts) = {
        let mut cache = CACHE.lock();
        (cache.start(now), cache.outgoing(now, id, peer))
    };
    if refresh {
        let started = std::thread::Builder::new()
            .name("wake-information".into())
            .spawn(move || {
                let cards = native::read().unwrap_or_default();
                CACHE.lock().finish(Instant::now(), cards);
            });
        if started.is_err() {
            CACHE.lock().busy = false;
        }
    }
    let facts = facts?;
    let mut session = shared.session.lock();
    if session.v3_session_id()? != id || session.peer()? != peer {
        return None;
    }
    packet(&mut session, facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_matches_the_devices_network_and_requires_both_permissions() {
        let mac = [2, 17, 34, 51, 68, 85];
        let ip = [192, 168, 1, 2];
        let yes = card(ip, 24, mac, true, true).unwrap();
        assert!(yes.armed && yes.sleep);
        assert!(!card(ip, 24, mac, true, false).unwrap().sleep);
        let no = card([10, 0, 0, 1], 24, mac, false, true).unwrap();
        assert!(!no.armed);
        assert_eq!(best(&[yes, no], None, Some(Ipv4Addr::new(10, 0, 0, 4))), no);
        assert_eq!(best(&[], None, None), Wake::default());
        for (addr, prefix, mac) in [
            (ip, 40, mac),
            (ip, 24, [255; 6]),
            (ip, 24, [0; 6]),
            ([127, 0, 0, 1], 24, mac),
        ] {
            assert!(card(addr, prefix, mac, true, true).is_none());
        }
    }

    #[test]
    fn three_address_changes_cause_one_extra_read_and_only_new_facts_are_sent() {
        let start = Instant::now();
        let at = |sec| start + Duration::from_secs(sec);
        let peer = PeerId::udp("192.168.1.2:44510".parse().unwrap());
        let mut cache = Cache::default();
        let card = card([192, 168, 1, 3], 24, [2, 1, 2, 3, 4, 5], true, true).unwrap();
        assert!(cache.start(start));
        cache.finish(start, vec![card]);
        assert_eq!(cache.outgoing(start, 1, peer), Some(card));
        for sec in 1..=5 {
            if sec <= 3 {
                cache.invalidate(at(sec));
            }
            assert!(!cache.start(at(sec)));
            assert_eq!(cache.outgoing(at(sec), 1, peer), None);
        }
        assert!(cache.start(at(6)));
        cache.finish(at(6), vec![card]);
        assert_eq!(cache.outgoing(at(6), 1, peer), None);
        assert!(!cache.start(at(7)));
        cache.invalidate(at(8));
        assert!(cache.start(at(11)));
        cache.finish(at(11), vec![]);
        assert_eq!(cache.outgoing(at(11), 1, peer), Some(Wake::default()));
    }

    #[test]
    fn a_late_read_is_discarded_and_unchanged_facts_are_repeated_sparingly() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let peer = PeerId::udp("192.168.1.2:44510".parse().unwrap());
        let mut cache = Cache::default();
        assert!(cache.start(start));
        cache.invalidate(at(1));
        cache.finish(at(2), vec![]);
        assert_eq!(cache.outgoing(at(2), 1, peer), None);
        assert!(!cache.start(at(3)));
        assert!(cache.start(at(4)));
        cache.finish(at(5), vec![]);
        assert_eq!(cache.outgoing(at(5), 1, peer), Some(Wake::default()));
        assert_eq!(cache.outgoing(at(6), 1, peer), None);
        assert_eq!(cache.outgoing(at(35), 1, peer), Some(Wake::default()));
        assert_eq!(cache.outgoing(at(36), 2, peer), Some(Wake::default()));
        assert!(!cache.start(at(1804)));
        assert!(cache.start(at(1805)));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "reads the PC's physical adapters and power capabilities"]
    fn native_wake_reading() {
        let cards = native::read().expect("adapter query");
        println!(
            "Physical addresses read: {}, armed: {}, sleep supported: {}",
            cards.len(),
            cards.iter().filter(|c| c.armed).count(),
            cards.iter().filter(|c| c.sleep).count()
        );
        assert!(!cards.is_empty());
    }
}
