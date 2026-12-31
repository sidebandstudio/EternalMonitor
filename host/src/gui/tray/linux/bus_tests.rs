//! The tray icon and its notification fallback, end to end over D-Bus. A
//! private session bus, without service files, stands in for the desktop:
//! the watcher and the notification server are fakes on it, and the panel's
//! clicks are real method calls. Run by scripts/test-linux-tray.sh.
use super::{activation, serve, Action, View};
use crate::gui::{
    tray::menu::{Now, TrayAction, TraySnapshot},
    ScreenMode,
};
use crate::i18n::{text_in, Device, Lang};
use eframe::egui;
use gio::{
    glib::{self, variant::ToVariant, MainContext, Variant},
    DBusCallFlags, DBusConnection, DBusConnectionFlags, DBusNodeInfo,
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
use tokio::sync::{oneshot::error::TryRecvError, watch};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
/// ksni keeps a token from the panel this long for the click after it.
const TOKEN_AGE: Duration = Duration::from_millis(100);
/// Long enough for anything that is coming to arrive.
const QUIET: Duration = Duration::from_millis(300);

const WATCHER_XML: &str = r#"
<node>
  <interface name="org.kde.StatusNotifierWatcher">
    <method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
    <method name="RegisterStatusNotifierHost"><arg type="s" direction="in"/></method>
    <property name="RegisteredStatusNotifierItems" type="as" access="read"/>
    <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    <property name="ProtocolVersion" type="i" access="read"/>
    <signal name="StatusNotifierItemRegistered"><arg type="s"/></signal>
    <signal name="StatusNotifierItemUnregistered"><arg type="s"/></signal>
    <signal name="StatusNotifierHostRegistered"/>
  </interface>
</node>"#;

const NOTIFICATIONS_XML: &str = r#"
<node>
  <interface name="org.freedesktop.Notifications">
    <method name="Notify">
      <arg type="s" direction="in"/><arg type="u" direction="in"/>
      <arg type="s" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="as" direction="in"/>
      <arg type="a{sv}" direction="in"/><arg type="i" direction="in"/>
      <arg type="u" direction="out"/>
    </method>
    <method name="CloseNotification"><arg type="u" direction="in"/></method>
    <signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
    <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
    <signal name="ActivationToken"><arg type="u"/><arg type="s"/></signal>
  </interface>
</node>"#;

/// The private bus of scripts/test-linux-tray.sh, never the desktop's.
fn private_bus() -> String {
    let address = std::env::var("ETERNAL_TEST_TRAY_BUS").expect("run scripts/test-linux-tray.sh");
    assert_eq!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), address);
    address
}

fn connect(address: &str) -> DBusConnection {
    DBusConnection::for_address_sync(
        address,
        DBusConnectionFlags::MESSAGE_BUS_CONNECTION | DBusConnectionFlags::AUTHENTICATION_CLIENT,
        None,
        gio::Cancellable::NONE,
    )
    .unwrap()
}

fn call(
    bus: &DBusConnection,
    destination: &str,
    path: &str,
    interface: &str,
    method: &str,
    args: Option<&Variant>,
) -> Result<Variant, glib::Error> {
    bus.call_sync(
        Some(destination),
        path,
        interface,
        method,
        args,
        None,
        DBusCallFlags::NO_AUTO_START,
        5000,
        gio::Cancellable::NONE,
    )
}

fn bus_call(bus: &DBusConnection, method: &str, args: &Variant) -> Variant {
    call(
        bus,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        method,
        Some(args),
    )
    .unwrap()
}

fn own(bus: &DBusConnection, name: &str) {
    // DO_NOT_QUEUE: anyone else owning it is a failure, not a wait.
    let reply = bus_call(bus, "RequestName", &(name, 4u32).to_variant());
    assert_eq!(reply.get::<(u32,)>(), Some((1,)), "{name} is free");
}

fn has_owner(bus: &DBusConnection, name: &str) -> bool {
    let reply = bus_call(bus, "NameHasOwner", &(name,).to_variant());
    reply.get::<(bool,)>().unwrap().0
}

fn owner(bus: &DBusConnection, name: &str) -> String {
    let reply = bus_call(bus, "GetNameOwner", &(name,).to_variant());
    reply.get::<(String,)>().unwrap().0
}

/// The names tray items hold on the bus.
fn items(bus: &DBusConnection) -> Vec<String> {
    let reply = bus_call(bus, "ListNames", &().to_variant());
    let (names,) = reply.get::<(Vec<String>,)>().unwrap();
    names
        .into_iter()
        .filter(|name| name.starts_with("org.kde.StatusNotifierItem-"))
        .collect()
}

/// Runs the fakes' callbacks until `done` gives a value, or `within` ends.
fn until<T>(
    context: &MainContext,
    within: Duration,
    mut done: impl FnMut() -> Option<T>,
) -> Option<T> {
    let deadline = Instant::now() + within;
    loop {
        while context.iteration(false) {}
        if let Some(value) = done() {
            return Some(value);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn settle(context: &MainContext, within: Duration) {
    until(context, within, || None::<()>);
}

/// Stands in for the panel's StatusNotifierWatcher, which a shell such as
/// Plasma, or GNOME with the AppIndicator extension, provides.
struct Watcher {
    bus: DBusConnection,
    /// Sender and service of each RegisterStatusNotifierItem.
    registered: Rc<RefCell<Vec<(String, String)>>>,
}

impl Watcher {
    fn start(address: &str) -> Self {
        Self::register(address, false)
    }

    fn register(address: &str, leave_during_setup: bool) -> Self {
        let bus = connect(address);
        let info = DBusNodeInfo::for_xml(WATCHER_XML)
            .unwrap()
            .lookup_interface(WATCHER)
            .unwrap();
        let registered = Rc::<RefCell<Vec<(String, String)>>>::default();
        let calls = registered.clone();
        let listed = registered.clone();
        bus.register_object(WATCHER_PATH, &info)
            .method_call(move |_, sender, _, _, method, args, invocation| {
                if method == "RegisterStatusNotifierItem" {
                    if let Some((service,)) = args.get::<(String,)>() {
                        let sender = sender.unwrap_or_default().to_owned();
                        calls.borrow_mut().push((sender, service));
                    }
                }
                invocation.return_value(None);
            })
            .property(move |connection, _, _, _, property| match property {
                "RegisteredStatusNotifierItems" => listed
                    .borrow()
                    .iter()
                    .map(|(_, service)| service.clone())
                    .collect::<Vec<_>>()
                    .to_variant(),
                "IsStatusNotifierHostRegistered" => {
                    if leave_during_setup {
                        // After registration, before ksni can install its own
                        // watcher. The property's original answer is in flight.
                        bus_call(&connection, "ReleaseName", &(WATCHER,).to_variant());
                    }
                    true.to_variant()
                }
                _ => 0i32.to_variant(),
            })
            .build()
            .unwrap();
        own(&bus, WATCHER);
        Watcher { bus, registered }
    }

    /// Sender and service of the first registration, once it is made.
    fn first(&self, context: &MainContext, within: Duration) -> Option<(String, String)> {
        until(context, within, || {
            self.registered.borrow().first().cloned()
        })
    }

    /// As when the shell exits or restarts: the watcher leaves the bus.
    fn stop(self) {
        self.bus.close_sync(gio::Cancellable::NONE).unwrap();
    }
}

/// Stands in for the desktop's notification server.
struct Notifier {
    bus: DBusConnection,
    /// Id and arguments of each Notify.
    notified: Rc<RefCell<VecDeque<(u32, Variant)>>>,
    closed: Rc<RefCell<Vec<u32>>>,
}

impl Notifier {
    fn start(address: &str) -> Self {
        let bus = connect(address);
        let info = DBusNodeInfo::for_xml(NOTIFICATIONS_XML)
            .unwrap()
            .lookup_interface(NOTIFICATIONS)
            .unwrap();
        let notified = Rc::<RefCell<VecDeque<(u32, Variant)>>>::default();
        let closed = Rc::<RefCell<Vec<u32>>>::default();
        let (calls, closes, last) = (notified.clone(), closed.clone(), Cell::new(40u32));
        bus.register_object(NOTIFICATIONS_PATH, &info)
            .method_call(move |bus, _, _, _, method, args, invocation| match method {
                "Notify" => {
                    let id = last.get() + 1;
                    last.set(id);
                    calls.borrow_mut().push_back((id, args));
                    invocation.return_value(Some(&(id,).to_variant()));
                }
                "CloseNotification" => {
                    if let Some((id,)) = args.get::<(u32,)>() {
                        closes.borrow_mut().push(id);
                        // As a server does: 3 is "closed by a call".
                        let _ = bus.emit_signal(
                            None,
                            NOTIFICATIONS_PATH,
                            NOTIFICATIONS,
                            "NotificationClosed",
                            Some(&(id, 3u32).to_variant()),
                        );
                    }
                    invocation.return_value(None);
                }
                _ => invocation.return_dbus_error(
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    "not in this test",
                ),
            })
            .build()
            .unwrap();
        own(&bus, NOTIFICATIONS);
        Notifier {
            bus,
            notified,
            closed,
        }
    }

    /// The id of the next offer, once it is shown as the window offers it.
    fn next(&self, context: &MainContext) -> u32 {
        self.next_message(
            context,
            crate::build_identity::NAME,
            &text_in(Lang::En, "Still running", &[]),
        )
    }

    fn next_message(&self, context: &MainContext, title: &str, message: &str) -> u32 {
        let (id, args) = until(context, Duration::from_secs(5), || {
            self.notified.borrow_mut().pop_front()
        })
        .expect("the window offers a notification");
        let (app, replaces, icon, summary, body, actions, hints, timeout) = args
            .get::<(
                String,
                u32,
                String,
                String,
                String,
                Vec<String>,
                HashMap<String, Variant>,
                i32,
            )>()
            .unwrap();
        assert_eq!(
            (app.as_str(), replaces, icon.as_str(), summary.as_str()),
            (crate::build_identity::NAME, 0, "", title)
        );
        assert_eq!(body, message);
        assert_eq!(actions, ["default", "Open"]);
        assert!(hints.is_empty(), "{hints:?}");
        assert_eq!(timeout, 30_000);
        id
    }

    fn emit(&self, signal: &str, args: impl ToVariant) {
        self.bus
            .emit_signal(
                None,
                NOTIFICATIONS_PATH,
                NOTIFICATIONS,
                signal,
                Some(&args.to_variant()),
            )
            .unwrap();
        self.bus.flush_sync(gio::Cancellable::NONE).unwrap();
    }

    fn was_closed(&self, id: u32) -> bool {
        self.closed.borrow().contains(&id)
    }

    fn stop(self) {
        self.bus.close_sync(gio::Cancellable::NONE).unwrap();
    }
}

struct Entry {
    id: i32,
    label: String,
    enabled: bool,
}

/// The menu as the panel reads it, without separators.
fn menu(host: &DBusConnection, item: &str) -> (u32, Vec<Entry>) {
    type Node = (i32, HashMap<String, Variant>, Vec<Variant>);
    let args = (0i32, -1i32, Vec::<String>::new()).to_variant();
    let reply = call(host, item, "/MenuBar", MENU, "GetLayout", Some(&args)).unwrap();
    let (revision, (_, _, children)) = reply.get::<(u32, Node)>().unwrap();
    let entries = children
        .iter()
        .map(|child| child.get::<Node>().expect("a menu entry"))
        .filter(|(_, properties, _)| {
            properties.get("type").and_then(|kind| kind.str()) != Some("separator")
        })
        .map(|(id, properties, _)| Entry {
            id,
            label: properties
                .get("label")
                .and_then(|label| label.str().map(str::to_owned))
                .unwrap_or_default(),
            enabled: properties
                .get("enabled")
                .and_then(|enabled| enabled.get::<bool>())
                .unwrap_or(true),
        })
        .collect();
    (revision, entries)
}

fn clickable(entries: &[Entry]) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| entry.enabled)
        .map(|entry| entry.label.clone())
        .collect()
}

fn id_of(entries: &[Entry], label: &str) -> i32 {
    entries
        .iter()
        .find(|entry| entry.label == label)
        .unwrap_or_else(|| panic!("{label:?} in the menu"))
        .id
}

/// Waits for `menu` to show `wanted`, and returns it.
fn menu_shows(
    context: &MainContext,
    host: &DBusConnection,
    item: &str,
    wanted: &[String],
) -> (u32, Vec<Entry>) {
    let mut last = Vec::new();
    until(context, Duration::from_secs(3), || {
        let (revision, entries) = menu(host, item);
        last = clickable(&entries);
        (last == wanted).then_some((revision, entries))
    })
    .unwrap_or_else(|| panic!("menu {last:?}, wanted {wanted:?}"))
}

fn property(host: &DBusConnection, item: &str, name: &str) -> Variant {
    let args = (ITEM, name).to_variant();
    let reply = call(
        host,
        item,
        ITEM_PATH,
        "org.freedesktop.DBus.Properties",
        "Get",
        Some(&args),
    )
    .unwrap();
    reply.get::<(Variant,)>().unwrap().0
}

fn text(property: Variant) -> String {
    property.str().expect("a string").to_owned()
}

fn tool_tip(host: &DBusConnection, item: &str) -> String {
    // (icon name, pixmaps, title, description)
    text(property(host, item, "ToolTip").child_value(3))
}

fn view(now: Now, mode: ScreenMode, camera: bool, language: Lang) -> Option<View> {
    Some(View {
        state: TraySnapshot {
            now,
            device: "iPad".into(),
            mode: Some(mode),
            camera: camera.then(|| "iPad".into()),
        },
        language,
        device: Device::Ipad,
    })
}

fn next_action(
    context: &MainContext,
    events: &mpsc::Receiver<Action>,
    within: Duration,
) -> Option<(TrayAction, Option<String>)> {
    until(context, within, || events.try_recv().ok()).map(|a| (a.event, a.token))
}

fn no_action(context: &MainContext, events: &mpsc::Receiver<Action>) {
    if let Some(action) = next_action(context, events, QUIET) {
        panic!("nothing reaches the window, but {action:?} did");
    }
}

/// A click the panel makes, method `method` with `args` on `path`.
fn click(
    context: &MainContext,
    host: &DBusConnection,
    item: &str,
    events: &mpsc::Receiver<Action>,
    (path, interface, method, args): (&str, &str, &str, &Variant),
) -> (TrayAction, Option<String>) {
    call(host, item, path, interface, method, Some(args)).unwrap();
    next_action(context, events, Duration::from_secs(3)).expect("the click reaches the window")
}

/// The same with the activation token the panel passes just before it, as
/// Plasma and the AppIndicator extension do.
fn click_with_token(
    context: &MainContext,
    host: &DBusConnection,
    item: &str,
    events: &mpsc::Receiver<Action>,
    target: (&str, &str, &str, &Variant),
    token: &str,
) -> (TrayAction, Option<String>) {
    for _ in 0..5 {
        let started = Instant::now();
        let provide = (token,).to_variant();
        call(
            host,
            item,
            ITEM_PATH,
            ITEM,
            "ProvideXdgActivationToken",
            Some(&provide),
        )
        .unwrap();
        let (path, interface, method, args) = target;
        call(host, item, path, interface, method, Some(args)).unwrap();
        let took = started.elapsed();
        let (event, given) = next_action(context, events, Duration::from_secs(3))
            .expect("the click reaches the window");
        if given.as_deref() == Some(token) {
            return (event, given);
        }
        // Only a token older than ksni keeps may be lost, on a busy machine.
        assert!(
            given.is_none() && took >= TOKEN_AGE,
            "{event:?} came with {given:?} instead of {token:?} after {took:?}"
        );
    }
    panic!("the machine was too busy to pass a token in time, five times");
}

fn event(id: i32) -> Variant {
    (id, "clicked", 0i32.to_variant(), 0u32).to_variant()
}

#[test]
#[ignore = "scripts/test-linux-tray.sh provides a private session bus"]
fn the_tray_registers_acts_follows_the_window_and_comes_back_with_the_watcher() {
    let address = private_bus();
    let context = MainContext::new();
    context
        .with_thread_default(|| tray(&context, &address))
        .unwrap();
}

fn tray(context: &MainContext, address: &str) {
    let host = connect(address);
    assert!(!has_owner(&host, WATCHER), "a private bus has no watcher");
    let watcher = Watcher::start(address);
    let runtime = crate::capture::linux::portal::runtime().unwrap();
    let (views, changes) = watch::channel(None);
    let (sender, events) = mpsc::channel();
    let available = Arc::new(AtomicBool::new(false));
    let answered = Arc::new(AtomicBool::new(false));
    let task = runtime.spawn(serve(
        changes,
        sender,
        available.clone(),
        answered.clone(),
        egui::Context::default(),
    ));
    let is = |flag: &Arc<AtomicBool>| flag.load(Ordering::Acquire);

    // Until the setting is on, the desktop is not asked.
    settle(context, QUIET);
    assert!(watcher.registered.borrow().is_empty());
    assert!(!is(&answered) && !is(&available));
    assert!(items(&host).is_empty());

    // On: the item registers under its own name, from its own connection.
    let en = |key: &str| text_in(Lang::En, key, &[]);
    let chosen = |lang: Lang, key: &str| {
        text_in(lang, "{name} (chosen)", &[]).replace("{name}", &text_in(lang, key, &[]))
    };
    views
        .send(view(
            Now::Connected(true),
            ScreenMode::Mirror,
            false,
            Lang::En,
        ))
        .unwrap();
    let (sender_name, item) = watcher
        .first(context, Duration::from_secs(5))
        .expect("the item registers with the watcher");
    let prefix = format!("org.kde.StatusNotifierItem-{}-", std::process::id());
    assert!(item.starts_with(&prefix), "{item}");
    assert_eq!(owner(&host, &item), sender_name);
    assert!(
        until(context, Duration::from_secs(3), || (is(&available)
            && is(&answered))
        .then_some(()))
        .is_some(),
        "the window learns that the tray is there"
    );
    assert_eq!(
        text(property(&host, &item, "Id")),
        crate::build_identity::NAME
    );
    assert_eq!(text(property(&host, &item, "Status")), "Active");
    assert_eq!(text(property(&host, &item, "Menu")), "/MenuBar");
    assert!(property(&host, &item, "IconPixmap").n_children() > 0);
    let tip = tool_tip(&host, &item);
    assert!(tip.contains(&en("USB cable")), "{tip}");

    let (_, entries) = menu_shows(
        context,
        &host,
        &item,
        &[
            en("Second screen"),
            chosen(Lang::En, "Mirror"),
            en("Graphics tablet"),
            en("Open"),
            en("Disconnect"),
            en("Quit"),
        ],
    );
    // The name and how it is connected are said, not offered.
    for line in ["iPad".to_owned(), en("USB cable")] {
        let entry = entries.iter().find(|e| e.label == line);
        assert!(entry.is_some_and(|e| !e.enabled), "{line} is said");
    }

    // A left click on the icon opens the window, with the panel's token
    // when it gives one.
    let activate = (0i32, 0i32).to_variant();
    let on_icon = (ITEM_PATH, ITEM, "Activate", &activate);
    assert_eq!(
        click(context, &host, &item, &events, on_icon),
        (TrayAction::Open, None)
    );
    assert_eq!(
        click_with_token(context, &host, &item, &events, on_icon, "icon-token"),
        (TrayAction::Open, Some("icon-token".into()))
    );

    // Each entry does what it says. A blocked mode such as the graphics
    // tablet opens Settings, which needs the click's token to come forward.
    let clicked = |label: String| event(id_of(&entries, &label));
    let tablet = clicked(en("Graphics tablet"));
    assert_eq!(
        click_with_token(
            context,
            &host,
            &item,
            &events,
            ("/MenuBar", MENU, "Event", &tablet),
            "tablet-token"
        ),
        (
            TrayAction::Mode(ScreenMode::Tablet),
            Some("tablet-token".into())
        )
    );
    for (label, action) in [
        (en("Second screen"), TrayAction::Mode(ScreenMode::Second)),
        (
            chosen(Lang::En, "Mirror"),
            TrayAction::Mode(ScreenMode::Mirror),
        ),
        (en("Open"), TrayAction::Open),
        (en("Disconnect"), TrayAction::Disconnect),
    ] {
        let args = clicked(label);
        assert_eq!(
            click(
                context,
                &host,
                &item,
                &events,
                ("/MenuBar", MENU, "Event", &args)
            ),
            (action, None)
        );
    }
    let quit = clicked(en("Quit"));
    assert_eq!(
        click_with_token(
            context,
            &host,
            &item,
            &events,
            ("/MenuBar", MENU, "Event", &quit),
            "quit-token"
        ),
        (TrayAction::Quit, Some("quit-token".into()))
    );
    // The lines that only say something, the root and unknown entries do
    // nothing.
    call(
        &host,
        &item,
        "/MenuBar",
        MENU,
        "Event",
        Some(&clicked("iPad".into())),
    )
    .unwrap();
    assert!(call(&host, &item, "/MenuBar", MENU, "Event", Some(&event(0))).is_err());
    assert!(call(
        &host,
        &item,
        "/MenuBar",
        MENU,
        "Event",
        Some(&event(99_999))
    )
    .is_err());
    no_action(context, &events);

    // The window changes language and the camera comes on: the menu, the
    // tooltip and the status follow, without registering again.
    let de = |key: &str| text_in(Lang::De, key, &[]);
    assert_ne!(de("Quit"), en("Quit"), "German is translated");
    views
        .send(view(
            Now::Connected(false),
            ScreenMode::Tablet,
            true,
            Lang::De,
        ))
        .unwrap();
    let (revision, entries) = menu_shows(
        context,
        &host,
        &item,
        &[
            de("Second screen"),
            de("Mirror"),
            chosen(Lang::De, "Graphics tablet"),
            de("Stop the camera"),
            de("Open"),
            de("Disconnect"),
            de("Quit"),
        ],
    );
    assert_eq!(text(property(&host, &item, "Status")), "NeedsAttention");
    let tip = tool_tip(&host, &item);
    let mode = gio::glib::markup_escape_text(&de("Graphics tablet")).to_string();
    assert!(tip.contains("Wi-Fi") && tip.contains(&mode), "{tip}");
    let stop = event(id_of(&entries, &de("Stop the camera")));
    assert_eq!(
        click(
            context,
            &host,
            &item,
            &events,
            ("/MenuBar", MENU, "Event", &stop)
        ),
        (TrayAction::StopCamera, None)
    );
    let tablet = event(id_of(&entries, &chosen(Lang::De, "Graphics tablet")));

    // The iPad goes: its modes leave the menu, and a menu still open on the
    // old entries cannot choose one.
    views
        .send(view(Now::Ready, ScreenMode::Tablet, false, Lang::De))
        .unwrap();
    let (later, _) = menu_shows(context, &host, &item, &[de("Open"), de("Quit")]);
    assert!(later > revision, "the panel is told to read the menu again");
    assert_eq!(text(property(&host, &item, "Status")), "Active");
    assert!(call(&host, &item, "/MenuBar", MENU, "Event", Some(&tablet)).is_err());
    no_action(context, &events);
    assert_eq!(
        watcher.registered.borrow().len(),
        1,
        "no second registration"
    );

    // The shell exits: the window learns that closing now quits, and the item
    // leaves the bus. It retries by itself, without a watcher to answer.
    watcher.stop();
    assert!(
        until(context, Duration::from_secs(3), || (!is(&available))
            .then_some(()))
        .is_some(),
        "the window learns that the tray went"
    );
    assert!(
        until(context, Duration::from_secs(4), || (!has_owner(
            &host, &item
        ))
        .then_some(()))
        .is_some(),
        "{item} leaves the bus"
    );
    assert!(
        until(context, Duration::from_secs(3), || items(&host)
            .is_empty()
            .then_some(()))
        .is_some(),
        "no item stays on the bus: {:?}",
        items(&host)
    );
    assert!(is(&answered));
    settle(context, Duration::from_secs(1));
    assert!(!is(&available));

    // Registration can succeed after the panel has gone. A successful
    // method reply alone must never make closing hide the window.
    let transient = Watcher::register(address, true);
    let (_, abandoned) = transient
        .first(context, Duration::from_secs(8))
        .expect("registration with the short-lived panel");
    assert!(
        until(context, Duration::from_secs(3), || {
            (!has_owner(&host, WATCHER) && !has_owner(&host, &abandoned)).then_some(())
        })
        .is_some(),
        "the incomplete registration is released"
    );
    assert!(!is(&available));
    transient.stop();

    // It comes back: the item registers again by itself, as the window now
    // stands.
    let watcher = Watcher::start(address);
    let (sender_name, again) = watcher
        .first(context, Duration::from_secs(8))
        .expect("the item registers again within its retry");
    assert_ne!(again, item);
    assert!(again.starts_with(&prefix), "{again}");
    assert_eq!(owner(&host, &again), sender_name);
    assert!(
        until(context, Duration::from_secs(3), || is(&available)
            .then_some(()))
        .is_some(),
        "the window learns that the tray is back"
    );
    menu_shows(context, &host, &again, &[de("Open"), de("Quit")]);
    assert_eq!(
        click(
            context,
            &host,
            &again,
            &events,
            (ITEM_PATH, ITEM, "Activate", &activate)
        ),
        (TrayAction::Open, None)
    );

    // Off, or the window closes: the item leaves the bus in bounded time and
    // nothing more reaches the window.
    drop(views);
    assert!(
        until(context, Duration::from_secs(3), || task
            .is_finished()
            .then_some(()))
        .is_some(),
        "the tray task ends"
    );
    assert!(!is(&available));
    assert!(
        until(context, Duration::from_secs(3), || items(&host)
            .is_empty()
            .then_some(()))
        .is_some(),
        "no item stays on the bus: {:?}",
        items(&host)
    );
    assert!(
        until(context, Duration::from_secs(3), || {
            matches!(events.try_recv(), Err(mpsc::TryRecvError::Disconnected)).then_some(())
        })
        .is_some(),
        "every tray item is released"
    );
    assert_eq!(watcher.registered.borrow().len(), 1);
    watcher.stop();
}

#[test]
#[ignore = "scripts/test-linux-tray.sh provides a private session bus"]
fn the_notification_hands_over_only_its_own_token() {
    let address = private_bus();
    let context = MainContext::new();
    context
        .with_thread_default(|| notifications(&context, &address))
        .unwrap();
}

fn notifications(context: &MainContext, address: &str) {
    let host = connect(address);
    assert!(
        !has_owner(&host, NOTIFICATIONS),
        "a private bus has no notification server"
    );
    let notifier = Notifier::start(address);
    let ctx = egui::Context::default();
    let wait = Duration::from_secs(5);

    // Other notifications, their clicks and closes, and other actions on its
    // own are not its click. Its own click hands over its own token.
    let mut offer = activation::offer(&ctx);
    let id = notifier.next(context);
    notifier.emit("ActivationToken", (id + 100, "someone else's"));
    notifier.emit("ActionInvoked", (id + 100, "default"));
    notifier.emit("NotificationClosed", (id + 100, 2u32));
    notifier.emit("ActionInvoked", (id, "something else"));
    settle(context, QUIET);
    assert!(matches!(offer.try_recv(), Err(TryRecvError::Empty)));
    assert!(!notifier.was_closed(id));
    notifier.emit("ActivationToken", (id, "own-token"));
    notifier.emit("ActionInvoked", (id, "default"));
    let token = until(context, wait, || offer.try_recv().ok());
    assert_eq!(token.as_deref(), Some("own-token"));
    assert!(
        until(context, wait, || notifier.was_closed(id).then_some(())).is_some(),
        "the clicked notification is withdrawn"
    );

    // A server without activation tokens: the click still counts, with
    // nothing to activate.
    let mut offer = activation::offer(&ctx);
    let id = notifier.next(context);
    notifier.emit("ActionInvoked", (id, "default"));
    let token = until(context, wait, || offer.try_recv().ok());
    assert_eq!(token.as_deref(), Some(""));
    assert!(until(context, wait, || notifier.was_closed(id).then_some(())).is_some());

    // Dismissed: the offer ends without a token.
    let mut offer = activation::offer(&ctx);
    let id = notifier.next(context);
    notifier.emit("NotificationClosed", (id, 2u32));
    let ended = until(context, wait, || match offer.try_recv() {
        Err(TryRecvError::Empty) => None,
        other => Some(other),
    });
    assert_eq!(ended, Some(Err(TryRecvError::Closed)));

    // The window came back another way and dropped the offer: the
    // notification is withdrawn in bounded time.
    let offer = activation::offer(&ctx);
    let id = notifier.next(context);
    drop(offer);
    assert!(
        until(context, wait, || notifier.was_closed(id).then_some(())).is_some(),
        "a dropped offer withdraws its notification"
    );
    settle(context, QUIET);
    assert!(
        notifier.notified.borrow().is_empty(),
        "one notification each"
    );
    // The camera reminder can open the window, never grant camera access.
    // Changing readers replaces it. Dismissal, a click or an answer must
    // never produce an invitation on every frame.
    let mut tray = super::Tray::default();
    let title = "A program wants the camera";
    let message = "Choose a camera on your iPad. It stays off until then.";
    let question = Some(("reader-one", message));
    let next = Some(("reader-two", message));
    assert_eq!(tray.camera_prompt(&ctx, question), None);
    let first = notifier.next_message(context, title, message);
    assert_eq!(tray.camera_prompt(&ctx, question), None);
    assert_eq!(tray.camera_prompt(&ctx, next), None);
    let second = notifier.next_message(context, title, message);
    assert!(until(context, wait, || notifier.was_closed(first).then_some(())).is_some());
    notifier.emit("ActivationToken", (first, "expired"));
    notifier.emit("ActionInvoked", (first, "default"));
    notifier.emit("ActivationToken", (second, "open-camera-window"));
    notifier.emit("ActionInvoked", (second, "default"));
    let token = until(context, wait, || tray.camera_prompt(&ctx, next));
    assert_eq!(token.as_deref(), Some("open-camera-window"));
    assert!(until(context, wait, || notifier.was_closed(second).then_some(())).is_some());
    assert_eq!(tray.camera_prompt(&ctx, next), None);
    assert_eq!(tray.camera_prompt(&ctx, None), None);
    assert_eq!(tray.camera_prompt(&ctx, question), None);
    let third = notifier.next_message(context, title, message);
    notifier.emit("NotificationClosed", (third, 2u32));
    settle(context, QUIET);
    assert_eq!(tray.camera_prompt(&ctx, question), None);
    assert_eq!(tray.camera_prompt(&ctx, next), None);
    let last = notifier.next_message(context, title, message);
    assert_eq!(tray.camera_prompt(&ctx, None), None);
    assert!(until(context, wait, || notifier.was_closed(last).then_some(())).is_some());
    settle(context, QUIET);
    assert!(notifier.notified.borrow().is_empty());
    // The next server can reuse an ID for a different application.
    // No action or close from this offer belongs to the new server.
    let mut orphan = activation::offer(&ctx);
    let old = notifier.next(context);
    notifier.stop();
    let replacement = Notifier::start(address);
    settle(context, QUIET);
    replacement.emit("ActivationToken", (old, "someone else's"));
    replacement.emit("ActionInvoked", (old, "default"));
    settle(context, QUIET);
    assert!(orphan.try_recv().is_err());
    drop(orphan);
    settle(context, QUIET);
    assert!(!replacement.was_closed(old));

    // winit can report minimized=false on an unfocused Wayland window
    // even when it has just been minimized. Losing the panel must still
    // offer an activation and keep it available until focus comes back.
    let tray = super::Tray {
        wayland: true,
        ..Default::default()
    };
    let focus = |focused| {
        ctx.input_mut(|input| {
            let view = input.raw.viewports.get_mut(&input.raw.viewport_id).unwrap();
            view.minimized = Some(false);
            view.focused = Some(focused);
        })
    };
    focus(false);
    tray.hide(&ctx);
    assert!(tray.recover(&ctx, |_| unreachable!()));
    tray.open(&ctx);
    tray.restoring
        .set(Some(Instant::now() - Duration::from_secs(3)));
    assert!(!tray.recover(&ctx, |_| unreachable!()));
    let id = replacement.next(context);
    assert!(!tray.recover(&ctx, |_| unreachable!()));
    assert!(tray.hidden.get());
    replacement.emit("ActivationToken", (id, "bring-back"));
    replacement.emit("ActionInvoked", (id, "default"));
    let mut got = None;
    assert!(until(context, wait, || {
        assert!(!tray.recover(&ctx, |token| got = Some(token.to_owned())));
        got.as_ref().map(|_| ())
    })
    .is_some());
    assert_eq!(got.as_deref(), Some("bring-back"));
    assert!(tray.hidden.get());
    focus(true);
    assert!(!tray.recover(&ctx, |_| unreachable!()));
    assert!(!tray.hidden.get());
    assert!(tray.offer.take().is_none());
    replacement.stop();
}
