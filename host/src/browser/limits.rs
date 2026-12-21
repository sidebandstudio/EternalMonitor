//! How many browsers may be on their way in at once.

use std::collections::VecDeque;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use tokio::sync::{oneshot, OwnedSemaphorePermit, Semaphore};

/// How long a newcomer waits for the one before it to leave.
const LEAVE_LIMIT: Duration = Duration::from_secs(1);

/// A fixed number of places, in all and for one address. When they are taken,
/// a newcomer asks the oldest to leave, and gets the place once everything
/// that one held is gone.
pub(super) struct Places {
    all: usize,
    each: usize,
    free: Arc<Semaphore>,
    taken: Mutex<Taken>,
}

#[derive(Default)]
struct Taken {
    /// Oldest first. One asked to leave is no longer here.
    entries: VecDeque<Entry>,
    last_id: u64,
}

struct Entry {
    id: u64,
    from: IpAddr,
    held: bool,
    /// Dropped with the entry, which asks its place to leave.
    _stay: oneshot::Sender<()>,
}

/// One place, given back when dropped.
pub(super) struct Place {
    id: u64,
    places: Arc<Places>,
    wanted: oneshot::Receiver<()>,
    permit: Option<OwnedSemaphorePermit>,
}

impl Places {
    pub fn new(all: usize, each: usize) -> Arc<Self> {
        Arc::new(Self {
            all,
            each,
            free: Arc::new(Semaphore::new(all)),
            taken: Mutex::default(),
        })
    }

    /// None while nobody it could replace may be asked to leave, or if that
    /// one does not leave in time.
    pub async fn admit(self: &Arc<Self>, from: IpAddr) -> Option<Place> {
        let mut place = self.enter(from)?;
        let permit = Arc::clone(&self.free).acquire_owned();
        place.permit = tokio::time::timeout(LEAVE_LIMIT, permit).await.ok()?.ok();
        place.permit.is_some().then_some(place)
    }

    fn enter(self: &Arc<Self>, from: IpAddr) -> Option<Place> {
        let mut taken = self.taken.lock();
        let own = taken.entries.iter().filter(|entry| entry.from == from);
        let own_full = own.count() >= self.each;
        if own_full || taken.entries.len() >= self.all {
            let oldest = taken
                .entries
                .iter()
                .position(|entry| !entry.held && (!own_full || entry.from == from))?;
            taken.entries.remove(oldest);
        }
        taken.last_id += 1;
        let id = taken.last_id;
        let (stay, wanted) = oneshot::channel();
        taken.entries.push_back(Entry {
            id,
            from,
            held: false,
            _stay: stay,
        });
        Some(Place {
            id,
            places: Arc::clone(self),
            wanted,
            permit: None,
        })
    }
}

impl Place {
    /// Returns once a newcomer wants this place.
    pub async fn wanted(&mut self) {
        let _ = (&mut self.wanted).await;
    }

    /// Whether newcomers must leave this place alone. False if one has
    /// already asked for it.
    pub fn hold(&self, held: bool) -> bool {
        let mut taken = self.places.taken.lock();
        let entry = taken.entries.iter_mut().find(|entry| entry.id == self.id);
        entry.map(|entry| entry.held = held).is_some()
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut taken = self.places.taken.lock();
        taken.entries.retain(|entry| entry.id != self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([192, 0, 2, last])
    }

    fn wanted(place: &mut Place) -> bool {
        place.wanted.try_recv() == Err(oneshot::error::TryRecvError::Closed)
    }

    #[tokio::test]
    async fn a_newcomer_takes_the_oldest_place_of_its_address() {
        let places = Places::new(4, 2);
        let mut other = places.admit(ip(9)).await.unwrap();
        let mut first = places.admit(ip(1)).await.unwrap();
        let mut second = places.admit(ip(1)).await.unwrap();
        let third = places.admit(ip(1)).await.unwrap();
        assert!(wanted(&mut first) && !first.hold(true));
        assert!(!wanted(&mut second) && !wanted(&mut other));
        drop(first);
        // One being answered keeps its place; the other gives way.
        assert!(second.hold(true));
        let fourth = places.admit(ip(1)).await.unwrap();
        assert!(!wanted(&mut second));
        assert!(fourth.hold(true));
        assert!(places.admit(ip(1)).await.is_none(), "for a moment");
        assert!(fourth.hold(false));
        drop(third);
        assert!(places.admit(ip(1)).await.is_some());
    }

    #[tokio::test]
    async fn the_oldest_of_all_leaves_for_another_address() {
        let places = Places::new(3, 2);
        let mut held = Vec::new();
        for n in 1..=3 {
            held.push(places.admit(ip(n)).await.unwrap());
        }
        let newcomer = tokio::spawn({
            let places = Arc::clone(&places);
            async move { places.admit(ip(4)).await }
        });
        held[0].wanted().await;
        assert!(!wanted(&mut held[1]) && !wanted(&mut held[2]));
        held.remove(0);
        held.extend(newcomer.await.unwrap());
        assert_eq!((held.len(), places.free.available_permits()), (3, 0));
        drop(held);
        assert!(places.taken.lock().entries.is_empty());
        assert_eq!(places.free.available_permits(), 3);
    }

    /// The limit is on what is alive, not on who has a place: the next one
    /// starts only once the last has let go of everything.
    #[tokio::test(start_paused = true)]
    async fn no_more_are_ever_alive_than_there_are_places() {
        let places = Places::new(8, 2);
        let alive = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for n in 0..200u8 {
            let (places, alive, most) = (places.clone(), alive.clone(), most.clone());
            tasks.push(tokio::spawn(async move {
                let mut place = places.admit(ip(n % 40)).await?;
                let now = alive.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                let _ = tokio::time::timeout(Duration::from_secs(10), place.wanted()).await;
                // Cleaning up takes a while, and the place is held until then.
                tokio::time::sleep(Duration::from_millis(20)).await;
                alive.fetch_sub(1, Ordering::SeqCst);
                Some(())
            }));
        }
        let mut served = 0;
        for task in tasks {
            served += usize::from(task.await.unwrap().is_some());
        }
        assert_eq!(most.load(Ordering::SeqCst), 8);
        assert!(served > 8, "{served}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_place_that_is_never_given_back_is_not_waited_for() {
        let places = Places::new(1, 1);
        let stuck = places.admit(ip(1)).await.unwrap();
        let started = tokio::time::Instant::now();
        assert!(places.admit(ip(2)).await.is_none());
        assert_eq!(started.elapsed(), LEAVE_LIMIT);
        drop(stuck);
        assert!(places.admit(ip(2)).await.is_some());
    }
}
