//! Announces this Mac on the network, and notices when macOS doesn't let it.
//!
//! macOS 15 and later ask once whether an app may find devices on the local
//! network, the first time it sends anything there. So nothing is sent until
//! the Mac's screen may be recorded: before that there is nothing to connect
//! to, and one question at a time is enough. There is no way to ask macOS
//! what the user answered; a refused app can't reach any address on the
//! network, so an empty message is tried now and then.

use std::io;
use std::net::{Ipv4Addr, UdpSocket};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use objc2_core_graphics::CGPreflightScreenCaptureAccess;
use parking_lot::Mutex;
use tracing::{info, warn};

use crate::bonjour::Announcement;
use crate::control::SharedControl;

/// The running announcement, for the goodbye at quit.
pub type Announced = Arc<Mutex<Option<Announcement>>>;

/// How often it looks while something is missing: a permission or a network.
const LOOKS: Duration = Duration::from_secs(2);
const LOOKS_AGAIN: Duration = Duration::from_secs(30);

/// Announces the host on a thread of its own, as soon as it makes sense.
pub fn announce(shared: SharedControl, port: u16) -> Announced {
    let announced = Announced::default();
    let slot = announced.clone();
    let started = std::thread::Builder::new()
        .name("local-network".into())
        .spawn(move || {
            let computer = shared.computer.clone();
            let start = || Announcement::start(port, &computer.shown(), computer.proto());
            let mut names_seen = 0;
            once_allowed(
                shared.this_mac,
                || CGPreflightScreenCaptureAccess(),
                || std::thread::sleep(LOOKS),
                || {
                    computer.wait_for_change(&mut names_seen, Duration::ZERO);
                    *slot.lock() = start();
                },
            );
            loop {
                let missing = shared.this_mac
                    && (shared.client_connected() || look(&shared, &slot, send_nothing, start));
                let pause = if missing { LOOKS } else { LOOKS_AGAIN };
                if computer.wait_for_change(&mut names_seen, pause) {
                    if let Some(service) = slot.lock().as_ref() {
                        service.rename(&computer.shown(), computer.proto());
                    }
                }
            }
        });
    if let Err(error) = started {
        warn!(%error, "Could not start announcing this Mac on the network");
    }
    announced
}

/// Does `then` once `this_mac`'s screen may be recorded: anything sent
/// before makes macOS ask a second question.
fn once_allowed(
    this_mac: bool,
    allowed: impl Fn() -> bool,
    mut wait: impl FnMut(),
    then: impl FnOnce(),
) {
    while this_mac && !allowed() {
        wait();
    }
    then();
}

/// Notes whether macOS lets the app onto the network, and announces it again
/// once it does, and after an announcement ended or never began. Whether to
/// look again soon.
fn look(
    shared: &SharedControl,
    announced: &Announced,
    send: impl FnMut(Ipv4Addr) -> io::Result<()>,
    start: impl FnOnce() -> Option<Announcement>,
) -> bool {
    // A look that can't tell leaves the last answer standing.
    let Some(refused) = refused(&crate::network::home_addresses_now(), send) else {
        return true;
    };
    let before = shared.local_network_refused.swap(refused, Ordering::SeqCst);
    if refused != before {
        info!(refused, "Local Network permission");
    }
    let mut announced = announced.lock();
    let runs = announced
        .as_ref()
        .is_some_and(|service| !service.has_ended());
    if !refused && (before || !runs) {
        // The old one first, or macOS numbers the new one.
        *announced = None;
        *announced = start();
    }
    refused
}

/// Whether macOS keeps the app from sending: not if one of this Mac's own
/// addresses reaches the network, and yes if macOS turns every one away.
/// `None` when neither shows, as with no network or one that is down.
fn refused(
    addresses: &[Ipv4Addr],
    mut send: impl FnMut(Ipv4Addr) -> io::Result<()>,
) -> Option<bool> {
    let mut turned_away = 0;
    for &from in addresses {
        match send(from) {
            Ok(()) => return Some(false),
            Err(error) if error.raw_os_error() == Some(libc::EHOSTUNREACH) => turned_away += 1,
            Err(_) => {}
        }
    }
    (turned_away > 0 && turned_away == addresses.len()).then_some(true)
}

/// An mDNS message without a question, to everyone who listens for them.
fn send_nothing(from: Ipv4Addr) -> io::Result<()> {
    let socket = UdpSocket::bind((from, 0))?;
    socket2::SockRef::from(&socket).set_multicast_if_v4(&from)?;
    socket.send_to(&[0; 12], (Ipv4Addr::new(224, 0, 0, 251), 5353))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Nothing is sent: macOS would ask.
    use super::*;

    #[test]
    fn only_a_mac_that_reaches_nobody_was_refused() {
        let (wifi, cable) = (Ipv4Addr::new(192, 0, 2, 1), Ipv4Addr::new(192, 0, 2, 2));
        let on_wifi_only = |answer: fn() -> io::Result<()>| {
            move |from| {
                if from == wifi {
                    turned_away()
                } else {
                    answer()
                }
            }
        };
        assert_eq!(refused(&[wifi, cable], |_| turned_away()), Some(true));
        assert_eq!(
            refused(&[wifi, cable], on_wifi_only(|| Ok(()))),
            Some(false)
        );
        // Nothing was sent, but not because macOS said no.
        assert_eq!(refused(&[wifi, cable], on_wifi_only(down)), None);
        assert_eq!(refused(&[wifi], |_| down()), None);
        assert_eq!(refused(&[], |_| turned_away()), None);
    }

    fn turned_away() -> io::Result<()> {
        Err(io::Error::from_raw_os_error(libc::EHOSTUNREACH))
    }

    fn down() -> io::Result<()> {
        Err(io::Error::from_raw_os_error(libc::ENETDOWN))
    }

    /// The whole look, from the list of addresses to what the window reads.
    #[test]
    fn a_refusal_stands_until_something_was_sent() {
        use crate::network::{set_test_adapters, Adapter, Kind, TEST_ADAPTERS_IN_USE};
        let _in_use = TEST_ADAPTERS_IN_USE.lock();
        let wifi = Ipv4Addr::new(192, 168, 1, 20);
        let shared = SharedControl::new(0, 15_000_000);
        let says = || shared.local_network_refused.load(Ordering::SeqCst);
        let look = |answer: fn() -> io::Result<()>| {
            let (mut tried, mut announced) = (Vec::new(), false);
            let send = |from| {
                tried.push(from);
                answer()
            };
            let soon = look(&shared, &Announced::default(), send, || {
                announced = true;
                None
            });
            // None runs yet: every look that may announces one.
            assert_eq!(announced, !soon);
            (soon, tried)
        };
        let on = |ipv4: Vec<Ipv4Addr>| {
            set_test_adapters(Some(vec![Adapter {
                name: "en0".into(),
                kind: Kind::Wifi,
                up: true,
                gateway: true,
                ipv4,
            }]))
        };
        on(vec![]);
        assert_eq!(look(turned_away), (true, vec![]));
        assert!(!says(), "no network is no refusal");
        // Every look has the address to try, the first one too.
        on(vec![wifi]);
        assert_eq!(look(turned_away), (true, vec![wifi]));
        assert!(says());
        assert_eq!(look(down), (true, vec![wifi]));
        assert!(says(), "a network that is down proves nothing");
        on(vec![]);
        assert_eq!(look(turned_away), (true, vec![]));
        assert!(says(), "and neither does none");
        on(vec![wifi]);
        assert_eq!(look(|| Ok(())), (false, vec![wifi]));
        assert!(!says());
        assert_eq!(look(|| Ok(())), (false, vec![wifi]), "macOS said no once");
        assert_eq!(look(down), (true, vec![wifi]));
        assert!(!says());
        set_test_adapters(None);
    }

    #[test]
    fn nothing_is_announced_before_the_screen_may_be_recorded() {
        use std::cell::Cell;
        let (waits, announced) = (Cell::new(0), Cell::new(None));
        let run = |this_mac| {
            waits.set(0);
            once_allowed(
                this_mac,
                || waits.get() == 3,
                || waits.set(waits.get() + 1),
                || announced.set(Some(waits.get())),
            );
            announced.take()
        };
        assert_eq!(run(true), Some(3));
        assert_eq!(run(false), Some(0), "a host without a Mac's screen");
    }
}
