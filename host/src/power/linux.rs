//! logind's delay lock gives the transport a chance to say goodbye before
//! sleep or shutdown. It never prevents either operation. Only the desktop
//! host listens, on its own context so a slow UI cannot miss the deadline.
//! The messages are handled on a thread of their own ([`Queue`]), so the
//! lock is let go within [`super::RELEASE_WAIT`] even while the session is
//! busy.
//!
//! Only this computer's sleep and shutdown are heard. Another user signing
//! out is none of this session's business, and this user signing out ends
//! the app with SIGTERM, which takes the quit path and its goodbye.

use super::{Message, Queue, SharedControl};
use gio::{
    glib::{
        variant::{Handle, ToVariant},
        MainContext, Variant,
    },
    prelude::UnixFDListExtManual,
    DBusConnection, DBusSignalFlags,
};
use std::{cell::RefCell, os::fd::OwnedFd, rc::Rc};
use tokio::sync::oneshot;

const LOGIN: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";

/// Dropping the sender ends the private listener and closes its delay fd.
pub struct Watch {
    _stop: oneshot::Sender<()>,
}

pub fn watch(shared: SharedControl) -> Watch {
    let (stop, done) = oneshot::channel();
    let worker = std::thread::Builder::new()
        .name("linux-power".into())
        .spawn(move || {
            let context = MainContext::new();
            let result = context.with_thread_default(|| {
                let Ok(bus) = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE)
                else {
                    tracing::debug!("No system bus for sleep notifications");
                    return;
                };
                let Some(queue) = Queue::start(shared) else {
                    return;
                };
                let lock = Rc::new(RefCell::new(None));
                let signals = subscribe(&bus, &lock, move |message| queue.hand(message));
                let _ = context.block_on(done);
                // GDBus defers destroying signal callbacks on this context.
                // Close the delay fd before the context stops dispatching.
                drop(signals);
                lock.borrow_mut().take();
                while context.iteration(false) {}
            });
            if let Err(error) = result {
                tracing::warn!(%error, "Could not listen for Linux sleep notifications");
            }
        });
    if let Err(error) = worker {
        tracing::warn!(%error, "Could not start Linux power listener");
    }
    Watch { _stop: stop }
}

fn delay(bus: &DBusConnection) -> Option<OwnedFd> {
    let args = (
        "sleep:shutdown",
        "EternalMonitor",
        "Tell the connected device why its session ended",
        "delay",
    );
    let result = bus.call_with_unix_fd_list_sync(
        Some(LOGIN),
        PATH,
        MANAGER,
        "Inhibit",
        Some(&args.to_variant()),
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        1000,
        None::<&gio::UnixFDList>,
        gio::Cancellable::NONE,
    );
    let (reply, descriptors) = result
        .inspect_err(|error| tracing::debug!(%error, "No delay lock for the iPad goodbye"))
        .ok()?;
    let (Handle(index),) = reply.get()?;
    descriptors?.get(index).ok()
}

fn notification(name: &str, parameters: &Variant) -> Option<Message> {
    let (preparing,) = parameters.get::<(bool,)>()?;
    match name {
        "PrepareForSleep" => Some(if preparing {
            Message::Suspend
        } else {
            Message::Resume
        }),
        "PrepareForShutdown" => Some(Message::EndSession {
            ending: preparing,
            logoff: false,
            close_app: false,
        }),
        _ => None,
    }
}

fn subscribe(
    bus: &DBusConnection,
    lock: &Rc<RefCell<Option<OwnedFd>>>,
    deliver: impl Fn(Message) + 'static,
) -> (gio::SignalSubscription, gio::SignalSubscription) {
    let current = lock.clone();
    let power = bus.subscribe_to_signal(
        Some(LOGIN),
        Some(MANAGER),
        None,
        Some(PATH),
        None,
        DBusSignalFlags::NONE,
        move |signal| {
            let Some(event) = notification(signal.signal_name, signal.parameters) else {
                return;
            };
            deliver(event);
            // The host waits only for its bounded goodbye, then lets logind
            // proceed even when the transport failed or the session is
            // busy. Rearm after waking or when a shutdown is cancelled.
            match event {
                Message::Suspend | Message::EndSession { ending: true, .. } => {
                    current.borrow_mut().take();
                }
                _ if current.borrow().is_none() => {
                    *current.borrow_mut() = delay(signal.connection);
                }
                _ => {}
            }
        },
    );
    let current = lock.clone();
    let owner = bus.subscribe_to_signal(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
        Some("/org/freedesktop/DBus"),
        Some(LOGIN),
        DBusSignalFlags::NONE,
        move |signal| {
            if let Some((_, _, name)) = signal.parameters.get::<(String, String, String)>() {
                current.borrow_mut().take();
                if !name.is_empty() {
                    *current.borrow_mut() = delay(signal.connection);
                }
            }
        },
    );
    *lock.borrow_mut() = delay(bus);
    (power, owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only this computer going down, or coming back, is a message.
    /// Sessions of this or another user coming and going are not.
    #[test]
    fn only_sleep_and_shutdown_are_messages() {
        let preparing = |on: bool| (on,).to_variant();
        assert_eq!(
            notification("PrepareForSleep", &preparing(true)),
            Some(Message::Suspend)
        );
        assert_eq!(
            notification("PrepareForSleep", &preparing(false)),
            Some(Message::Resume)
        );
        assert_eq!(
            notification("PrepareForShutdown", &preparing(true)),
            Some(Message::EndSession {
                ending: true,
                logoff: false,
                close_app: false,
            })
        );
        let session = (
            String::from("c2"),
            String::from("/org/freedesktop/login1/session/c2"),
        )
            .to_variant();
        assert_eq!(notification("SessionRemoved", &session), None);
        assert_eq!(notification("SessionNew", &session), None);
        let user = (1001u32, String::from("/org/freedesktop/login1/user/_1001")).to_variant();
        assert_eq!(notification("UserRemoved", &user), None);
        assert_eq!(notification("PrepareForLogout", &preparing(true)), None);
    }
}
