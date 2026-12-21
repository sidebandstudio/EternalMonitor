//! How many browsers may be on their way in at once, so that a paired one
//! always finds room.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::oneshot;

/// Connections to the page's server, in all and from one address. A browser
/// opens a handful to load the page, each closed once answered.
const CONNECTIONS: usize = 32;
const CONNECTIONS_EACH: usize = 8;

/// Browsers with a WebRTC connection that have not paired yet, in all and
/// from one address: a reload can overlap the page it replaces.
const WAITING: usize = 8;
const WAITING_EACH: usize = 2;

#[derive(Default)]
pub(super) struct Connections(Mutex<HashMap<IpAddr, usize>>);

/// One connection's place, held until it closes.
pub(super) struct Connection {
    from: IpAddr,
    connections: Arc<Connections>,
}

impl Connections {
    pub fn admit(self: &Arc<Self>, from: IpAddr) -> Option<Connection> {
        let mut open = self.0.lock();
        let all: usize = open.values().sum();
        let each = open.get(&from).copied().unwrap_or(0);
        if all >= CONNECTIONS || each >= CONNECTIONS_EACH {
            return None;
        }
        open.insert(from, each + 1);
        Some(Connection {
            from,
            connections: Arc::clone(self),
        })
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut open = self.connections.0.lock();
        if let Some(each) = open.get_mut(&self.from) {
            *each -= 1;
            if *each == 0 {
                open.remove(&self.from);
            }
        }
    }
}

/// The browsers waiting to pair, oldest first. Only paired browsers reserve
/// the viewer; these have a place here instead. When there is no other, a
/// newcomer takes the oldest one's that has not sent its login yet.
#[derive(Default)]
pub(super) struct Waiting(Mutex<Places>);

#[derive(Default)]
struct Places {
    taken: VecDeque<Place>,
    last_id: u64,
}

struct Place {
    id: u64,
    from: IpAddr,
    logging_in: bool,
    /// Dropped with the place, which tells its browser's ticket.
    _held: oneshot::Sender<()>,
}

/// A waiting browser's place, given back when dropped.
pub(super) struct Ticket {
    id: u64,
    waiting: Arc<Waiting>,
    lost: oneshot::Receiver<()>,
}

impl Waiting {
    /// None while everyone it could replace is logging in, which takes a
    /// moment.
    pub fn admit(self: &Arc<Self>, from: IpAddr) -> Option<Ticket> {
        let mut places = self.0.lock();
        let each = places.taken.iter().filter(|place| place.from == from);
        let own_full = each.count() >= WAITING_EACH;
        if own_full || places.taken.len() >= WAITING {
            let oldest = places
                .taken
                .iter()
                .position(|place| !place.logging_in && (!own_full || place.from == from))?;
            places.taken.remove(oldest);
        }
        places.last_id += 1;
        let id = places.last_id;
        let (held, lost) = oneshot::channel();
        places.taken.push_back(Place {
            id,
            from,
            logging_in: false,
            _held: held,
        });
        Some(Ticket {
            id,
            waiting: Arc::clone(self),
            lost,
        })
    }
}

impl Ticket {
    /// Returns once a newer browser has taken this place.
    pub async fn lost(&mut self) {
        let _ = (&mut self.lost).await;
    }

    /// The login has arrived: the place is this browser's until it is
    /// answered. False if a newer one just took it.
    pub fn logging_in(&self) -> bool {
        let mut places = self.waiting.0.lock();
        let place = places.taken.iter_mut().find(|place| place.id == self.id);
        place.map(|place| place.logging_in = true).is_some()
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.waiting
            .0
            .lock()
            .taken
            .retain(|place| place.id != self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([192, 0, 2, last])
    }

    fn lost(ticket: &mut Ticket) -> bool {
        ticket.lost.try_recv() == Err(oneshot::error::TryRecvError::Closed)
    }

    #[test]
    fn connections_are_limited_in_all_and_for_each_address() {
        let connections = Arc::new(Connections::default());
        let mut open: Vec<_> = (0..CONNECTIONS_EACH)
            .map(|_| connections.admit(ip(1)).unwrap())
            .collect();
        assert!(connections.admit(ip(1)).is_none());
        open.pop();
        open.push(connections.admit(ip(1)).unwrap());
        while open.len() < CONNECTIONS {
            let from = ip((open.len() / CONNECTIONS_EACH) as u8 + 1);
            open.push(connections.admit(from).unwrap());
        }
        assert!(connections.admit(ip(200)).is_none());
        drop(open);
        assert!(connections.0.lock().is_empty());
        assert!(connections.admit(ip(200)).is_some());
    }

    #[test]
    fn a_newer_browser_takes_the_place_of_the_oldest_from_its_address() {
        let waiting = Arc::new(Waiting::default());
        let mut other = waiting.admit(ip(9)).unwrap();
        let mut first = waiting.admit(ip(1)).unwrap();
        let mut second = waiting.admit(ip(1)).unwrap();
        let mut third = waiting.admit(ip(1)).unwrap();
        assert!(lost(&mut first) && !first.logging_in());
        assert!(!lost(&mut second) && !lost(&mut third) && !lost(&mut other));
        drop(second);
        let mut fourth = waiting.admit(ip(1)).unwrap();
        assert!(!lost(&mut third), "a place given back is free");
        // One that is logging in keeps its place; the other gives way.
        assert!(third.logging_in());
        let fifth = waiting.admit(ip(1)).unwrap();
        assert!(!lost(&mut third) && lost(&mut fourth));
        assert!(fifth.logging_in());
        assert!(waiting.admit(ip(1)).is_none(), "for a moment");
        assert!(waiting.admit(ip(2)).is_some());
    }

    #[test]
    fn a_newcomer_always_finds_a_place() {
        let waiting = Arc::new(Waiting::default());
        let mut tickets: Vec<_> = (0..WAITING as u8)
            .map(|n| waiting.admit(ip(n)).unwrap())
            .collect();
        assert!(!tickets.iter_mut().any(lost));
        let mut newcomer = waiting.admit(ip(200)).unwrap();
        assert!(!lost(&mut newcomer));
        assert!(lost(&mut tickets[0]));
        assert!(!tickets[1..].iter_mut().any(lost));
        assert_eq!(waiting.0.lock().taken.len(), WAITING);
    }
}
