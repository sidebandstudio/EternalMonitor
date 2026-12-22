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

use mdns_sd::ServiceDaemon;
use objc2_core_graphics::CGPreflightScreenCaptureAccess;
use parking_lot::Mutex;
use tracing::{info, warn};

use crate::control::SharedControl;

/// The running announcement, for the goodbye at quit.
pub type Announced = Arc<Mutex<Option<ServiceDaemon>>>;

/// How often it looks while something is missing: a permission or a network.
const LOOKS: Duration = Duration::from_secs(2);
const LOOKS_AGAIN: Duration = Duration::from_secs(30);

/// Announces the host on a thread of its own, as soon as it makes sense.
pub fn announce(
    shared: SharedControl,
    port: u16,
    on_browse: impl FnMut() + Send + 'static,
) -> Announced {
    let announced = Announced::default();
    let slot = announced.clone();
    let started = std::thread::Builder::new()
        .name("local-network".into())
        .spawn(move || {
            while shared.this_mac && !CGPreflightScreenCaptureAccess() {
                std::thread::sleep(LOOKS);
            }
            *slot.lock() = crate::discovery::advertise_service(port, on_browse);
            if !shared.this_mac {
                return;
            }
            loop {
                let missing = shared.client_connected() || look(&shared, &slot, port);
                std::thread::sleep(if missing { LOOKS } else { LOOKS_AGAIN });
            }
        });
    if let Err(error) = started {
        warn!(%error, "Could not start announcing this Mac on the network");
    }
    announced
}

/// Notes whether macOS lets the app onto the network, and announces it again
/// once it does. Whether to look again soon.
fn look(shared: &SharedControl, announced: &Announced, port: u16) -> bool {
    let addresses = crate::network::home_addresses();
    let refused = refused(&addresses, send_nothing);
    let before = shared.local_network_refused.swap(refused, Ordering::SeqCst);
    if refused != before {
        info!(refused, "Local Network permission");
    }
    if before && !refused {
        if let Some(mdns) = &*announced.lock() {
            crate::discovery::advertise_again(mdns, port);
        }
    }
    refused || addresses.is_empty()
}

/// Whether nothing can be sent from any of this Mac's own addresses. One
/// network that is down, or none at all, is no refusal.
fn refused(addresses: &[Ipv4Addr], mut send: impl FnMut(Ipv4Addr) -> io::Result<()>) -> bool {
    !addresses.is_empty()
        && addresses.iter().all(|&from| {
            send(from).is_err_and(|error| error.raw_os_error() == Some(libc::EHOSTUNREACH))
        })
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
        let error = |code| Err(io::Error::from_raw_os_error(code));
        let (wifi, cable) = (Ipv4Addr::new(192, 0, 2, 1), Ipv4Addr::new(192, 0, 2, 2));
        assert!(refused(&[wifi, cable], |_| error(libc::EHOSTUNREACH)));
        assert!(!refused(&[wifi, cable], |from| {
            if from == wifi {
                error(libc::EHOSTUNREACH)
            } else {
                Ok(())
            }
        }));
        for other in [libc::ENETDOWN, libc::EADDRNOTAVAIL] {
            assert!(!refused(&[wifi], |_| error(other)));
        }
        assert!(!refused(&[], |_| error(libc::EHOSTUNREACH)));
    }
}
