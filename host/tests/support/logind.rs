//! A private bus stands in for logind. No machine changes its power state.
use super::*;
use gio::{
    glib::{
        variant::{Handle, ToVariant},
        MainContext,
    },
    DBusCallFlags, DBusConnection, DBusConnectionFlags, DBusNodeInfo, UnixFDList,
};
use std::{io::Read, os::unix::net::UnixStream, sync::mpsc};

const NAME: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const XML: &str = r#"
<node>
  <interface name="org.freedesktop.login1.Manager">
    <method name="Inhibit">
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="h" direction="out"/>
    </method>
  </interface>
</node>"#;

#[test]
#[ignore = "scripts/test-linux-power.sh provides a private bus"]
fn sleep_wake_shutdown_and_cancellation() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let address = std::env::var("ETERNAL_TEST_POWER_BUS").expect("run scripts/test-linux-power.sh");
    assert_eq!(std::env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap(), address);
    let context = MainContext::new();
    context
        .with_thread_default(|| run(&context, &address))
        .unwrap();
}

fn run(context: &MainContext, address: &str) {
    let service = DBusConnection::for_address_sync(
        address,
        DBusConnectionFlags::MESSAGE_BUS_CONNECTION | DBusConnectionFlags::AUTHENTICATION_CLIENT,
        None,
        gio::Cancellable::NONE,
    )
    .unwrap();
    let info = DBusNodeInfo::for_xml(XML)
        .unwrap()
        .lookup_interface(MANAGER)
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let registration = service
        .register_object(PATH, &info)
        .method_call(move |_, _, _, _, _, parameters, request| {
            let Ok((read, write)) = UnixStream::pair() else {
                return;
            };
            let fds = UnixFDList::from_array([write]);
            // Keep assertions outside the GLib callback.
            let _ = tx.send((read, parameters));
            request.return_value_with_unix_fd_list(Some(&(Handle(0),).to_variant()), Some(&fds));
        })
        .build()
        .unwrap();
    let primary = service
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(NAME, 4u32).to_variant()),
            None,
            DBusCallFlags::NONE,
            3000,
            gio::Cancellable::NONE,
        )
        .unwrap();
    assert_eq!(primary.get::<(u32,)>(), Some((1,)));

    let acquire = || {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            context.iteration(false);
            if let Ok((read, args)) = rx.try_recv() {
                let (what, who, _, how) = args.get::<(String, String, String, String)>().unwrap();
                assert_eq!(
                    (what.as_str(), who.as_str(), how.as_str()),
                    ("sleep:shutdown", "EternalMonitor", "delay")
                );
                read.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
                break read;
            }
            assert!(Instant::now() < deadline, "No delay lock");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let send = |name, preparing: bool| {
        service
            .emit_signal(None, PATH, MANAGER, name, Some(&(preparing,).to_variant()))
            .unwrap();
    };
    let mut rig = Rig::start(FEATURE_POWER_BYE | FEATURE_SUPPORTS_NACK);
    let watch = power::linux::watch(rig.shared.clone());
    let mut delay = acquire();

    // A busy session holds logind up no longer than the goodbye's own wait,
    // and the sleep it missed changes nothing once the session frees.
    let busy = rig.shared.session.lock();
    let started = Instant::now();
    send("PrepareForSleep", true);
    assert_eq!(delay.read(&mut [0]).unwrap(), 0, "logind may proceed");
    let waited = started.elapsed();
    drop(busy);
    assert!(
        waited < SLEEP_WAIT + Duration::from_millis(400),
        "{waited:?}"
    );
    send("PrepareForSleep", false);
    delay = acquire();
    let heard = rig.goodbyes(Duration::from_millis(300));
    assert!(heard.is_empty(), "{heard:?}");
    assert!(rig.shared.client_connected(), "nothing changed late");

    for (nonce, signal, reason) in [
        (2, "PrepareForSleep", ByeReason::HostSleeping),
        (3, "PrepareForShutdown", ByeReason::HostPoweringOff),
    ] {
        // Hold delivery up on purpose. A task which lets logind proceed
        // before it even obtains the session must fail while it's blocked.
        let busy = rig.shared.session.lock();
        delay
            .set_read_timeout(Some(Duration::from_millis(75)))
            .unwrap();
        send(signal, true);
        let pending = delay.read(&mut [0]).unwrap_err();
        assert!(matches!(
            pending.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ));
        drop(busy);
        delay
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        assert_eq!(delay.read(&mut [0]).unwrap(), 0, "logind may proceed");
        // Already sent when logind was let go.
        assert_eq!(rig.goodbyes_now(), [reason; 3]);
        assert!(!rig.shared.client_connected());
        assert_eq!(rig.ask(100 + nonce, Duration::from_millis(300)), None);
        send(signal, false);
        delay = acquire();
        assert_eq!(rig.connect(nonce), Some(HelloStatus::Ok));
    }
    drop(watch);
    assert_eq!(delay.read(&mut [0]).unwrap(), 0, "lock released at exit");
    service.unregister_object(registration).unwrap();
}
