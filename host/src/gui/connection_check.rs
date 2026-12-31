//! What stands between an iPad and this PC: the home page names the first
//! thing in the way, and Help > Check connection lists them all. The status
//! of a cable, driver or firewall never stands in for a picture on the other
//! device.
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Frame, Margin, Stroke};

use super::cable_window;
use super::icons::Icon;
use super::mac_permission::Permission;
use super::notices::{firewall_fix_action, firewall_fix_offered, firewall_notice, INSTALLER_URL};
use super::port_notice::{mac_port_notice_text, port_notice_text};
use super::theme::*;
use super::widgets::{self, Tone};
use super::{
    open_system_settings, open_windows_page, AnalyzerApp, ClientSnapshot, Copied, Platform,
    StatsSnapshot, StreamState,
};
use crate::control::{SupervisorCommand, VddStatus};
use crate::firewall;
use crate::fix::Problem;
use crate::i18n::{tr, trf};
use crate::network::ListenOn;
use crate::relaunch::Reason;
use crate::transport::cable::way::{Order, Say};
use crate::transport::session::Connections;
use crate::transport::v3::NoList;
use crate::updates::{self, OlderSide};
use crate::vdd::VddTaskHealth;
use crate::vdd_device::DeviceState;

const LIMIT: Duration = Duration::from_secs(8);
const BETA_PAGE: &str = "https://github.com/sidebandstudio/EternalMonitor/releases/tag/beta";

#[derive(Default)]
struct Readings {
    address_present: Option<bool>,
    driver: Option<DeviceState>,
    address_update: Option<(String, String)>,
}

impl Readings {
    // A network change, restart, or another refresh can win the race.
    // Never replace a more recent Address or an adapter-specific binding.
    fn apply_address(&mut self, choice: &ListenOn, displayed: &mut String) {
        if let Some((before, after)) = self.address_update.take() {
            if *choice == ListenOn::All && *displayed == before {
                *displayed = after;
                #[cfg(all(windows, not(test)))]
                crate::discovery::address_changed();
            }
        }
    }
}

pub(super) struct Check {
    started: Instant,
    /// The firewall's read count once it has read the policy for this check.
    firewall_read: u64,
    pending: Option<Receiver<Readings>>,
    readings: Readings,
    beta: Option<(&'static str, Beta)>,
}

enum Beta {
    Looking {
        started: Instant,
        rx: Receiver<Result<Option<String>, updates::UpdateError>>,
    },
    Available(String),
    NoMatch,
    Failed,
}

impl Check {
    pub(super) fn start(snap: &StatsSnapshot, choice: &ListenOn) -> Self {
        let firewall_read = firewall::recheck_now();
        let (tx, rx) = mpsc::channel();
        let previous = snap.listen_addr.clone();
        let all = *choice == ListenOn::All;
        // Configuration Manager and adapter enumeration may block. Dropping
        // the dialog drops the receiver. Late results can't replace a recheck.
        let worker = std::thread::Builder::new()
            .name("connection-check".into())
            .spawn(move || {
                // All binds to 0.0.0.0, so changing networks doesn't force
                // the stream to rebind or refresh its displayed address.
                // For a specific adapter only the transport knows when it
                // has actually rebound. Check its current address as-is.
                let adapters = crate::network::adapters();
                let updated = adapters
                    .as_ref()
                    .filter(|_| all)
                    .and_then(|adapters| replacement(adapters, &previous, super::detect_local_ip));
                let address_present = adapters
                    .map(|adapters| on_adapter(&adapters, updated.as_ref().unwrap_or(&previous)));
                #[cfg(windows)]
                let driver = crate::vdd_device::query_confirmed();
                #[cfg(not(windows))]
                let driver = None;
                let _ = tx.send(Readings {
                    address_present,
                    driver,
                    address_update: updated.map(|address| (previous, address)),
                });
            });
        Self {
            started: Instant::now(),
            firewall_read,
            pending: worker.ok().map(|_| rx),
            readings: Readings::default(),
            beta: None,
        }
    }

    fn poll(&mut self) -> bool {
        let expired = self.started.elapsed() >= LIMIT;
        // The window can stay minimized past the deadline even if the
        // worker already queued a result from the previous network.
        if expired {
            self.pending = None;
        } else if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(readings) => {
                    self.readings = readings;
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.pending = None,
            }
        }
        if let Some((issue, Beta::Looking { started, rx })) = &self.beta {
            // A lookup can start long after the adapter check. Bound the
            // whole operation, including redirects, and ignore late replies.
            let next = if started.elapsed() >= LIMIT {
                Some(Beta::Failed)
            } else {
                match rx.try_recv() {
                    Ok(Ok(Some(version))) => Some(Beta::Available(version)),
                    Ok(Ok(None)) => Some(Beta::NoMatch),
                    Err(TryRecvError::Empty) => None,
                    _ => Some(Beta::Failed),
                }
            };
            if let Some(beta) = next {
                self.beta = Some((*issue, beta));
            }
        }
        !expired && !self.firewall_ready()
    }

    fn firewall_ready(&self) -> bool {
        !cfg!(windows) || firewall::read_count() >= self.firewall_read
    }
}

/// Whether an adapter that is up has the `ip:port` address.
fn on_adapter(adapters: &[crate::network::Adapter], address: &str) -> bool {
    address
        .parse::<std::net::SocketAddrV4>()
        .is_ok_and(|addr| adapters.iter().any(|a| a.up && a.ipv4.contains(addr.ip())))
}

/// The address to show instead of `previous`, found with `detect`. Keep a live
/// address until a better network comes up.
fn replacement(
    adapters: &[crate::network::Adapter],
    previous: &str,
    detect: impl FnOnce(u16) -> String,
) -> Option<String> {
    let port = previous.rsplit_once(':')?.1.parse().ok()?;
    if let Ok(old) = previous.parse::<std::net::SocketAddrV4>() {
        if on_adapter(adapters, previous) {
            let preferred = crate::network::automatic(adapters, Some((*old.ip()).into()))?;
            return (preferred != *old.ip()).then(|| format!("{preferred}:{port}"));
        }
    }
    Some(detect(port)).filter(|next| next != previous)
}

/// Work the shown address out again on a thread of its own: the network may
/// come up, or be another one, after the stream started.
pub(super) fn refresh_address(shared: &crate::control::SharedControl) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static READING: AtomicBool = AtomicBool::new(false);
    // The transport follows a chosen network by itself.
    if *shared.listen_on.lock() != ListenOn::All || READING.swap(true, Ordering::SeqCst) {
        return;
    }
    let shared = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("address-read".into())
        .spawn(move || {
            let previous = super::PIPELINE_STATS.lock().listen_addr.clone();
            let updated = crate::network::listed()
                .and_then(|adapters| replacement(&adapters, &previous, super::detect_local_ip));
            if let Some(address) = updated {
                let mut readings = Readings {
                    address_update: Some((previous, address)),
                    ..Default::default()
                };
                let choice = shared.listen_on.lock().clone();
                readings.apply_address(&choice, &mut super::PIPELINE_STATS.lock().listen_addr);
            }
            READING.store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        READING.store(false, Ordering::SeqCst);
    }
}

/// How the connected iPad reaches this PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
    None,
    Wifi,
    Usb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Good,
    Waiting,
    Unknown,
    Attention,
    Checking,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            Self::Good => "Ready",
            Self::Waiting => "Waiting",
            Self::Unknown => "Not checked",
            Self::Attention => "Needs attention",
            Self::Checking => "Checking",
        }
    }
}

/// The label [`AnalyzerApp::action_button`] gives `action`, in English.
pub(super) fn action_label(action: Action) -> Option<&'static str> {
    Some(match action {
        Action::None | Action::Scan => return None,
        Action::Firewall(_) => "Fix it",
        Action::Security => "Open Windows Security",
        Action::Cable { fix: true } => "Fix it",
        Action::Cable { fix: false } => "Use Wi-Fi",
        Action::Installer => "Download installer",
        Action::Start => "Start streaming",
        Action::Retry => "Try again",
        Action::Network => "Open network settings",
        Action::Permission(_) => "Open System Settings",
        Action::Reopen => "Reopen EternalMonitor",
        Action::StartOver => "Start over",
    })
}

/// The one button that helps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    None,
    Scan,
    Firewall(u16),
    /// Windows Security, where the user turns off a block only they can.
    Security,
    /// The repair of the cable, or going on over Wi-Fi.
    Cable {
        fix: bool,
    },
    Installer,
    Start,
    /// Look at the port again now.
    Retry,
    /// The network settings.
    Network,
    /// Open the app again.
    Reopen,
    /// macOS' page for this permission.
    Permission(Permission),
    /// Begin the list of paired devices again.
    StartOver,
}

#[derive(Clone, Copy, Debug)]
struct Row {
    icon: Icon,
    /// In English, as in [`summary`].
    title: &'static str,
    state: State,
    detail: &'static str,
    action: Action,
    issue: Option<&'static str>,
}

impl Row {
    fn new(icon: Icon, title: &'static str, state: State, detail: &'static str) -> Self {
        Self {
            icon,
            title,
            state,
            detail,
            action: Action::None,
            issue: None,
        }
    }
    fn action(mut self, action: Action) -> Self {
        self.action = action;
        self
    }
    fn issue(mut self, issue: &'static str) -> Self {
        self.issue = Some(issue);
        self
    }
}

fn network(
    stream: StreamState,
    listed: bool,
    present: Option<bool>,
    active_wifi: bool,
    checking: bool,
) -> Row {
    use State::*;
    let row = |status, detail| Row::new(Icon::Activity, "Network", status, detail);
    match stream {
        StreamState::Off => row(
            Attention,
            tr("Streaming is off. Start it so your iPad can connect."),
        )
        .action(Action::Start),
        StreamState::WaitingForPort => row(
            Attention,
            tr("Something uses the connection your iPad needs. Click Done to see what."),
        )
        .action(Action::Retry),
        StreamState::Starting | StreamState::Recovering | StreamState::ShuttingDown => row(
            Waiting,
            tr("The stream is changing. Check again in a moment."),
        ),
        _ if active_wifi => row(Good, tr("Your iPad is connected over the network.")),
        _ if checking => row(Checking, tr("Looking for your network…")),
        _ if present == Some(false) => row(
            Attention,
            tr("This PC isn't on a network. Connect it to Wi-Fi or Ethernet, then check again."),
        )
        .action(Action::Network),
        _ if present.is_none() => row(
            Unknown,
            tr("Couldn't check the network. Make sure this PC is connected."),
        ),
        _ if !listed => row(
            Attention,
            tr("Your iPad may not find this PC by itself. Scan the QR code instead."),
        ),
        _ => row(Good, tr("This PC is on a network and ready for your iPad.")),
    }
}

fn firewall_title(report: Option<&firewall::Report>) -> String {
    let title = tr("Windows Firewall");
    match report.and_then(firewall::Report::shown_address) {
        Some(ip) => format!("{title} · {ip}"),
        None => title.into(),
    }
}

fn firewall_row(report: Option<&firewall::Report>, waiting: bool, link: Link) -> Row {
    use State::*;
    let row = |status, detail| Row::new(Icon::Lock, "Windows Firewall", status, detail);
    match link {
        // Whatever the rules say, this iPad got through. No repair needed.
        Link::Wifi => return row(Good, tr("It lets your iPad through.")),
        Link::Usb => {
            return row(
                Unknown,
                tr("A cable doesn't need it. Unplug the cable to check Wi-Fi."),
            )
        }
        Link::None => {}
    }
    if waiting {
        return row(Checking, tr("Checking the firewall…"));
    }
    match report {
        Some(r) if r.streamed() => row(Good, tr("It lets your iPad through.")),
        Some(r) if r.received() => {
            row(Unknown, tr("Couldn't check the firewall for this network."))
        }
        Some(r) if r.certain_block().is_some() => {
            let fix = firewall_fix_offered(Some(r));
            let detail = if r.has_alternative() {
                tr("It may be blocking your iPad")
            } else if fix {
                tr("It's blocking EternalMonitor. Click Fix it, and Windows asks for permission.")
            } else {
                tr("Windows blocks all incoming connections. Allow them in Windows Security, or use a cable.")
            };
            row(Attention, detail)
                .action(if fix {
                    Action::Firewall(r.port)
                } else {
                    Action::Security
                })
                .issue("firewall")
        }
        Some(r) if r.missing_permission() => {
            // A repair preserves a user's scoped permission. Only Windows
            // Security can change which interfaces it covers.
            let scoped = r.profiles.iter().any(|&(bit, verdict)| {
                verdict == firewall::Verdict::NoRule && r.has_scoped_allow(bit)
            });
            row(Attention, tr("It may be blocking your iPad"))
                .action(if scoped {
                    Action::Security
                } else {
                    Action::Firewall(r.port)
                })
                .issue("firewall")
        }
        Some(r) if matches!(r.verdict(), "blocked" | "partly_blocked") => row(
            Attention,
            tr("Look under Firewall & network protection whether EternalMonitor is allowed."),
        )
        .action(Action::Security)
        .issue("firewall"),
        Some(r) if r.verdict() == "off" && !r.profiles.is_empty() => row(
            Unknown,
            tr("It isn't blocking EternalMonitor. Other security apps aren't checked."),
        )
        .action(Action::Security),
        Some(r) if r.verdict() == "allowed" && !r.profiles.is_empty() => row(
            Good,
            tr("It isn't blocking EternalMonitor. Other security apps aren't checked."),
        ),
        _ => row(Unknown, tr("Couldn't check the firewall for this network.")),
    }
}

fn cable(on_usb: bool, on_wifi: bool, cables: Cables) -> Row {
    use State::*;
    let row = |status, detail| Row::new(Icon::Plug, "USB cable", status, detail);
    if on_usb {
        row(Good, tr("Your iPad is connected with the cable."))
    } else if cables.devices == 0 {
        row(Waiting, tr("No cable found. You don't need one on Wi-Fi."))
    } else if let Some((title, _, fix)) = cable_window::card(cables.say, cables.iphone) {
        row(Attention, title)
            .action(Action::Cable { fix })
            .issue("usb_service")
    } else {
        row(
            Waiting,
            if on_wifi {
                tr("The cable is in, but your iPad still uses Wi-Fi. On the iPad, tap Trust if it asks.")
            } else {
                tr("Unlock your iPad and open EternalMonitor on it.")
            },
        )
    }
}

fn display(
    status: VddStatus,
    tasks: VddTaskHealth,
    device: Option<DeviceState>,
    unsupported: bool,
    checking: bool,
) -> Row {
    use State::*;
    use VddStatus::*;
    let row = |status, detail| Row::new(Icon::Display, "Second screen", status, detail);
    if status == Active {
        return row(Good, tr("Windows is using it."));
    }
    if unsupported {
        return row(
            Waiting,
            tr("It works on some Windows 10 PCs, but not on this one. Use Mirror."),
        );
    }
    if status == Attaching {
        return row(Checking, tr("Windows is starting it…"));
    }
    if tasks == VddTaskHealth::NotResponding {
        return row(
            Attention,
            tr("Windows' display driver stopped responding. Restart the PC."),
        );
    }
    if tasks == VddTaskHealth::TasksMissing {
        return row(
            Attention,
            tr("Part of it is missing. Run Setup again to add it."),
        )
        .action(Action::Installer)
        .issue("second_screen_tasks");
    }
    if checking {
        return row(Checking, tr("Checking the display driver…"));
    }
    match device {
        Some(DeviceState::Missing | DeviceState::NoDriver | DeviceState::Problem(1 | 18 | 28)) => {
            row(
                Attention,
                tr("Its display driver isn't installed. Run Setup to add it."),
            )
            .action(Action::Installer)
        }
        Some(DeviceState::Problem(52)) => row(
            Attention,
            tr("Windows blocked its display driver. Use Mirror for now."),
        ),
        _ if status == TaskFailed => row(
            Attention,
            tr("It didn't start. Click Done to see what to do."),
        )
        .issue("second_screen_tasks"),
        _ if status == Failed => row(
            Attention,
            tr("It didn't start. Click Done to see what to do."),
        )
        .issue("second_screen"),
        // The driver is deliberately disabled while there is no receiver.
        Some(
            DeviceState::Problem(22)
            | DeviceState::NotStarted
            | DeviceState::NoMonitor
            | DeviceState::Ready,
        ) => row(
            Waiting,
            tr("It's installed. Connect your iPad and choose Second screen to use it."),
        ),
        Some(DeviceState::Problem(_)) => row(
            Attention,
            tr("Windows reports a problem with its display driver. Restart the PC."),
        ),
        None => row(
            Unknown,
            tr("Couldn't check its display driver. Mirror works without it."),
        ),
    }
}

fn versions(connected: bool, mismatch: Option<OlderSide>) -> Row {
    use State::*;
    let row = |status, detail| Row::new(Icon::Tablet, "App versions", status, detail);
    if connected {
        return row(Good, tr("The apps on your PC and iPad work together."));
    }
    match mismatch {
        Some(OlderSide::Pc) => row(
            Attention,
            tr("Update EternalMonitor on this PC, then connect again."),
        )
        .issue("version"),
        Some(_) => row(
            Attention,
            tr("Update EternalMonitor on your iPad, then connect again."),
        )
        .issue("version"),
        None => row(
            Waiting,
            tr("Connect your iPad to check that both apps work together."),
        ),
    }
}

/// The first thing on this PC that keeps an iPad from connecting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InTheWay {
    /// A few words for the picture of the desk.
    pub status: &'static str,
    pub title: String,
    pub body: String,
    pub action: Action,
    /// The code can still work, for example over another network.
    pub still_connects: bool,
}

/// What is on the cables: see [`crate::stats::PipelineStats::usb_devices`].
#[derive(Clone, Copy)]
struct Cables {
    reachable: bool,
    /// iPhones and iPads, whether Windows can reach them or not.
    devices: usize,
    ipads: usize,
    say: Say,
    iphone: bool,
}

impl Cables {
    fn of(snap: &StatsSnapshot) -> Self {
        Self {
            reachable: snap.usb_service_reachable,
            devices: snap.usb_devices + snap.usb_cabled_devices,
            ipads: snap.usb_ipads,
            say: snap.cable.say,
            iphone: snap.cable.iphone,
        }
    }
}

/// `online`: this PC has an address on a network. `port` is what to say
/// about the stream's port while something holds it. None while an iPad is
/// connected, and for anything that isn't certain.
fn in_the_way(
    stream: StreamState,
    online: bool,
    port: Option<(String, String)>,
    report: Option<&firewall::Report>,
    cables: Cables,
) -> Option<InTheWay> {
    let network = network(stream, true, Some(online), false, false);
    let firewall = firewall_row(report, false, Link::None);
    let cable = cable(false, false, cables);
    let wrong = |row: &Row| row.state == State::Attention;
    // Without the stream nothing works. Then the cable, when the user has
    // plugged an iPad in. What may be a phone that charges comes last.
    let row = if matches!(network.action, Action::Start | Action::Retry) {
        network
    } else if cables.ipads > 0 {
        [cable, network, firewall].into_iter().find(wrong)?
    } else {
        [network, firewall, cable].into_iter().find(wrong)?
    };
    let way = |status, (title, body): (&str, &str)| InTheWay {
        status,
        title: title.into(),
        body: body.into(),
        action: row.action,
        still_connects: false,
    };
    Some(match row.action {
        Action::Start => way(
            tr("Streaming is off"),
            (
                tr("Streaming is off"),
                tr("Click Start streaming so your iPad can connect."),
            ),
        ),
        // This copy's own last stream lets go of the port by itself.
        Action::Retry => {
            let (title, body) = port?;
            way(tr("Something is in the way"), (&title, &body))
        }
        Action::Network => way(
            tr("No network"),
            (
                tr("This PC isn't on a network"),
                // An iPad's cable that didn't work came first.
                if cables.ipads > 0 {
                    tr("Your cable works without one: open EternalMonitor on your iPad.")
                } else {
                    tr("Connect it to Wi-Fi or Ethernet, or plug your iPad in with a cable.")
                },
            ),
        ),
        Action::Firewall(_) | Action::Security if report?.blocks_pairing() => way(
            tr("Can't reach your iPad"),
            firewall_notice(report, cables.reachable)?,
        ),
        Action::Firewall(_) | Action::Security => {
            let title = firewall_title(report);
            let body = row.detail;
            InTheWay {
                still_connects: true,
                ..way(tr("Windows Firewall"), (&title, body))
            }
        }
        Action::Cable { .. } => {
            let (title, body, _) = cable_window::card(cables.say, cables.iphone)?;
            InTheWay {
                still_connects: !wrong(&network)
                    && !report.is_some_and(firewall::Report::blocks_pairing),
                ..way(tr("The cable isn't ready"), (title, body))
            }
        }
        Action::None
        | Action::Scan
        | Action::Installer
        | Action::Reopen
        | Action::Permission(_)
        | Action::StartOver => return None,
    })
}

/// [`in_the_way`] on a Mac: no firewall, driver or app of Apple's stands
/// between, but macOS may still want a permission. `sharing_stopped`: the
/// user stopped it in macOS' own menu. `cabled`: an iPhone or iPad is on a
/// cable, which works without a network.
fn mac_in_the_way(
    stream: StreamState,
    sharing_stopped: bool,
    online: bool,
    port: Option<(String, String)>,
    permission: Option<Permission>,
    sent: bool,
    cabled: bool,
) -> Option<InTheWay> {
    let way = |status, title: &str, body: &str, action| {
        Some(InTheWay {
            status,
            title: title.into(),
            body: body.into(),
            action,
            still_connects: false,
        })
    };
    match stream {
        StreamState::Off if sharing_stopped => {
            return way(
                tr("Streaming is off"),
                tr("You stopped sharing this Mac's screen"),
                tr("That was in the macOS menu bar. Click Start streaming to share it again."),
                Action::Start,
            )
        }
        StreamState::Off => {
            return way(
                tr("Streaming is off"),
                tr("Streaming is off"),
                tr("Click Start streaming so your iPhone or iPad can connect."),
                Action::Start,
            )
        }
        StreamState::WaitingForPort => {
            let (title, body) = port?;
            return way(tr("Something is in the way"), &title, &body, Action::Retry);
        }
        StreamState::Starting | StreamState::Recovering | StreamState::ShuttingDown => return None,
        StreamState::Ready | StreamState::Streaming | StreamState::Paused => {}
    }
    if permission != Some(Permission::ScreenRecording) && !online {
        return way(
            tr("No network"),
            tr("This Mac isn't on a network"),
            if cabled {
                tr("Your cable works without one: open EternalMonitor on your iPhone or iPad.")
            } else {
                tr("Connect it to Wi-Fi or Ethernet, or plug your iPhone or iPad in with a cable.")
            },
            Action::Network,
        );
    }
    permission.map(|permission| permission.in_the_way(sent))
}

/// Without the list of paired devices only older apps connect, if those may.
fn no_list(platform: Platform, why: NoList, older: bool) -> InTheWay {
    let (title, body) = no_list_text(platform, why);
    InTheWay {
        status: tr("Nothing can connect"),
        title: title.into(),
        body: body.into(),
        action: match why {
            NoList::Unreadable if platform == Platform::Linux => Action::Reopen,
            NoList::Unreadable => Action::StartOver,
            NoList::Unsigned => Action::None,
        },
        still_connects: older,
    }
}

pub(super) fn no_list_text(platform: Platform, why: NoList) -> (&'static str, &'static str) {
    match why {
        NoList::Unreadable if platform == Platform::Linux => (
            tr("This PC can't read its list of iPads"),
            tr("Unlock your desktop keyring and check that Secret Service is running. Then reopen EternalMonitor. Your pairings stay on this PC."),
        ),
        NoList::Unreadable => (
            platform.says(
                tr("This PC can't read its list of iPads"),
                tr("This Mac can't read its list of devices"),
            ),
            tr("Start over, then pair each iPad again. Your settings stay as they are."),
        ),
        NoList::Unsigned => (
            tr("This copy can't make a private connection"),
            tr("This is a test copy, and macOS doesn't let a test copy keep the keys. Use the finished EternalMonitor instead."),
        ),
    }
}

fn summary(rows: &[Row]) -> String {
    let mut text = String::from("Connection check");
    for row in rows {
        text.push_str(&format!("\n{}: {}", row.title, row.state.label()));
        if let Some(issue) = row.issue {
            text.push_str(&format!(" [{issue}]"))
        }
    }
    text
}

impl AnalyzerApp {
    /// What the home page puts where the iPad goes when this PC keeps it
    /// from connecting.
    pub(super) fn in_the_way(
        &self,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
    ) -> Option<InTheWay> {
        if client.peer.is_some() {
            return None;
        }
        let stream = StreamState::of(snap, client);
        let shared = &self.control.shared;
        if !matches!(stream, StreamState::Off | StreamState::WaitingForPort) {
            if let Some(Err(why)) = crate::transport::v3::paired(shared) {
                let older = shared.session.lock().connections() == Connections::Both;
                return Some(no_list(self.platform, why, older));
            }
        }
        let held = crate::startup::port::held();
        let way = match self.platform {
            Platform::Linux => in_the_way(
                stream,
                snap.online(),
                held.as_ref().and_then(|h| match h.by {
                    crate::startup::port::HeldBy::Blocked { .. } => Some((
                        tr("Another program is in the way").into(),
                        tr("A firewall or security app can do this. Allow EternalMonitor in it.")
                            .into(),
                    )),
                    _ => port_notice_text(h),
                }),
                None,
                Cables {
                    say: Say::Nothing,
                    ..Cables::of(snap)
                },
            ),
            Platform::Windows => in_the_way(
                stream,
                snap.online(),
                held.as_ref().and_then(port_notice_text),
                firewall::latest()
                    .map(|r| r.for_listener(&shared.listen_on.lock()))
                    .as_ref(),
                Cables::of(snap),
            ),
            Platform::Mac => mac_in_the_way(
                stream,
                #[cfg(target_os = "macos")]
                self.control
                    .shared
                    .sharing_stopped
                    .load(std::sync::atomic::Ordering::SeqCst),
                #[cfg(not(target_os = "macos"))]
                false,
                snap.online(),
                held.as_ref().and_then(mac_port_notice_text),
                client.permission,
                self.sent_for_screen_recording,
                snap.usb_ipads > 0,
            ),
        };
        // Discovery and the stream use different ports. Keep the code
        // visible even when the computer cannot announce itself.
        let way = way.or_else(|| {
            (self.platform == Platform::Windows
                && stream == StreamState::Ready
                && snap.online()
                && (!firewall::discovery_allowed() || crate::discovery::failed()))
            .then(|| InTheWay {
                status: tr("Check connection"),
                title: tr("Check connection").into(),
                body: tr("Your iPad may not find this PC by itself. Scan the QR code instead.")
                    .into(),
                action: Action::Scan,
                still_connects: true,
            })
        });
        // One click brings a disconnected iPad back over its cable.
        way.filter(|way| {
            matches!(way.action, Action::Start | Action::Retry) || !self.disconnected(snap)
        })
    }

    pub(super) fn check_connection(&mut self, snap: &StatsSnapshot) {
        self.connection_check = Some(Check::start(snap, &self.control.shared.listen_on.lock()));
    }

    /// The button for `action`.
    pub(super) fn action_button(
        &mut self,
        ui: &mut egui::Ui,
        action: Action,
        snap: &StatsSnapshot,
    ) {
        let button =
            |ui: &mut egui::Ui, label| widgets::button(ui, Tone::Primary, None, label).clicked();
        match action {
            Action::None | Action::Scan => {}
            Action::Firewall(port) => {
                firewall_fix_action(ui, crate::firewall_fix::progress(), port)
            }
            Action::Cable { fix: true } => {
                if button(ui, tr("Fix it")) {
                    self.connection_check = None;
                    self.fix_a_problem(Some(Problem::Cable));
                }
            }
            Action::Cable { fix: false } => {
                if button(ui, tr("Use Wi-Fi")) {
                    crate::transport::cable::order(Order::UseWifi);
                }
            }
            Action::Installer => {
                widgets::link(ui, tr("Download installer"), INSTALLER_URL);
            }
            Action::Start => {
                if button(ui, tr("Start streaming")) {
                    self.run_header_command(SupervisorCommand::Start, snap.stream_start_attempt);
                }
            }
            Action::Retry => {
                if button(ui, tr("Try again")) {
                    self.run_header_command(SupervisorCommand::Restart, snap.stream_start_attempt);
                }
            }
            Action::Security => {
                if button(ui, tr("Open Windows Security")) {
                    open_windows_page("windowsdefender://network");
                }
            }
            Action::Network => {
                if button(ui, tr("Open network settings")) {
                    match self.platform {
                        Platform::Windows => open_windows_page("ms-settings:network"),
                        Platform::Linux => {
                            #[cfg(target_os = "linux")]
                            super::linux::open_settings("network");
                        }
                        Platform::Mac => {
                            open_system_settings("com.apple.Network-Settings.extension")
                        }
                    }
                }
            }
            Action::Permission(permission) => {
                if button(ui, tr("Open System Settings")) {
                    self.sent_for_screen_recording |= permission == Permission::ScreenRecording;
                    permission.open_settings();
                }
            }
            Action::StartOver => {
                if button(ui, tr("Start over")) {
                    self.start_pairing_over();
                }
            }
            Action::Reopen => {
                if button(ui, tr("Reopen EternalMonitor")) {
                    self.restart_now(Reason::Plain);
                }
            }
        }
    }

    pub(super) fn draw_connection_check(
        &mut self,
        ctx: &egui::Context,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
    ) {
        let Some(mut check) = self.connection_check.take() else {
            return;
        };
        let waiting = check.poll();
        let reading = check.pending.is_some();
        if waiting || reading || matches!(check.beta, Some((_, Beta::Looking { .. }))) {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
        let connected = client.info.is_some() && !client.on_browser();
        let link = match connected {
            true if client.on_usb() => Link::Usb,
            true => Link::Wifi,
            false => Link::None,
        };
        let wifi = link == Link::Wifi;
        let shared = &self.control.shared;
        if check.readings.address_update.is_some() {
            let choice = shared.listen_on.lock().clone();
            check
                .readings
                .apply_address(&choice, &mut super::PIPELINE_STATS.lock().listen_addr);
        }
        // Only offer a repair after the firewall reader has refreshed.
        let report = if check.firewall_ready() {
            firewall::latest().map(|r| r.for_listener(&shared.listen_on.lock()))
        } else {
            None
        };
        let status = *shared.vdd_status.lock();
        let stream = StreamState::of(snap, client);
        let beat = shared.transport_beat.clone();
        let mut rows = [
            network(
                stream,
                snap.mdns_active && firewall::discovery_allowed(),
                check.readings.address_present,
                wifi,
                reading
                    || (check.readings.address_present == Some(true)
                        && firewall::discovery_allowed()
                        && crate::discovery::checking()),
            ),
            firewall_row(report.as_ref(), waiting, link),
            cable(client.on_usb(), wifi, Cables::of(snap)),
            display(
                status,
                crate::vdd::task_health(),
                check.readings.driver,
                crate::capture::second_screen::windows_unsupported(shared),
                reading,
            ),
            versions(connected, updates::recent_mismatch()),
        ];
        if self.platform == Platform::Linux {
            rows[1] = linux_local_network(link);
            rows[2] = if !client.on_usb() && !snap.usb_service_reachable {
                Row::new(
                    Icon::Plug,
                    "USB cable",
                    State::Waiting,
                    tr("For a wired connection, start usbmuxd, unlock the device and tap Trust."),
                )
            } else {
                cable(
                    client.on_usb(),
                    wifi,
                    Cables {
                        say: Say::Nothing,
                        ..Cables::of(snap)
                    },
                )
            };
            let (state, detail) = match status {
                VddStatus::Active => (State::Good, tr("The desktop has an active second screen.")),
                VddStatus::Attaching => (
                    State::Checking,
                    tr("Approve the desktop sharing request if prompted."),
                ),
                VddStatus::Failed | VddStatus::TaskFailed => (
                    State::Attention,
                    tr("The second screen could not start. See the message on the home page."),
                ),
                _ => (
                    State::Waiting,
                    tr("A virtual display is only added while a device uses Second screen."),
                ),
            };
            rows[3] = Row::new(Icon::Activity, "Second screen", state, detail);
        }
        let mut done = false;
        let mut recheck = false;
        let firewall_title = firewall_title(report.as_ref());
        let mut feedback = false;
        let modal = egui::Modal::new(egui::Id::new("connection-check"))
            .backdrop_color(Color32::from_black_alpha(175))
            .frame(
                Frame::new()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0, BORDER_STRONG))
                    .corner_radius(16.0)
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                widgets::dialog(ui, tr("Check connection"));
                ui.set_width((ctx.content_rect().width() - 80.0).clamp(300.0, 570.0));
                widgets::card_header(ui, tr("Check connection"), |ui| {
                    done = widgets::button(ui, Tone::Secondary, None, tr("Done")).clicked();
                });
                ui.add_space(6.0);
                let height = (ctx.content_rect().height() - 188.0).max(120.0);
                results(ui, height, |ui| {
                    for row in &rows {
                        widgets::divider(ui);
                        let (icon, color) = match row.state {
                            State::Attention => (Icon::Warning, WARNING),
                            State::Good => (Icon::Check, ACCENT),
                            State::Checking => (Icon::Activity, TEXT_MUTED),
                            _ => (row.icon, TEXT_MUTED),
                        };
                        // A badge's text is smaller than a button's.
                        let label = action_label(row.action).unwrap_or(row.state.label());
                        let width = widgets::button_width(ui, None, tr(label));
                        widgets::icon_row(
                            ui,
                            icon,
                            color,
                            if row.issue == Some("firewall") {
                                &firewall_title
                            } else {
                                tr(row.title)
                            },
                            row.detail,
                            width,
                            |ui| match row.action {
                                Action::None => {
                                    widgets::badge(ui, tr(row.state.label()), color);
                                }
                                action => self.action_button(ui, action, snap),
                            },
                        );
                    }
                    if let Some(issue) =
                        rows.iter().rev().filter_map(|row| row.issue).find(|issue| {
                            matches!(
                                *issue,
                                "second_screen_tasks" | "second_screen" | "usb_service"
                            )
                        })
                    {
                        widgets::divider(ui);
                        check.beta_row(ui, issue, &self.updates);
                    }
                    if let Some(port) = firewall_help_port(
                        self.platform,
                        stream,
                        link,
                        &snap.listen_addr,
                        beat.network_port(),
                    ) {
                        widgets::divider(ui);
                        self.firewall_help(ui, port);
                    }
                });
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    recheck = widgets::button_ex(
                        ui,
                        Tone::Secondary,
                        Some(Icon::Refresh),
                        tr("Check again"),
                        !(waiting || reading),
                        0.0,
                    )
                    .clicked();
                    feedback = widgets::button(ui, Tone::Ghost, Some(Icon::Mail), tr("Get help"))
                        .clicked();
                });
            });
        if feedback {
            self.open_check_feedback(summary(&rows));
        } else if !done && !modal.should_close() {
            self.connection_check = Some(if recheck {
                // Missing driver tasks stay reported: Setup, which puts them
                // back, closes this app first.
                Check::start(snap, &self.control.shared.listen_on.lock())
            } else {
                check
            });
        }
    }
}

// ── A firewall on Linux ─────────────────────────────────────────────────────
//
// Nothing here reads, changes or claims to know the firewall. The commands
// are for the person to run, scoped to one device on their own network.

fn linux_local_network(link: Link) -> Row {
    let row = |state, detail| Row::new(Icon::Lock, "Local network", state, detail);
    match link {
        Link::Wifi => row(
            State::Good,
            tr("The stream is reaching your device over the network."),
        ),
        Link::Usb => row(
            State::Waiting,
            tr("Your iPad uses the cable. For Wi-Fi, use the same local network on both devices. If this PC has a firewall, it must let in the streaming port."),
        ),
        Link::None => row(
            State::Waiting,
            tr("Use the same local network on both devices. If discovery fails, try the address or QR code. Check inbound UDP for the streaming port and multicast UDP 5353 for discovery."),
        ),
    }
}

/// A rule for the current port can still be removed after connecting or
/// stopping. Only offer to open it when this host is ready to receive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FirewallPort {
    number: u16,
    allow: bool,
}

fn firewall_help_port(
    platform: Platform,
    stream: StreamState,
    link: Link,
    listen_addr: &str,
    bound: u16,
) -> Option<FirewallPort> {
    if platform != Platform::Linux {
        return None;
    }
    let number = listen_addr
        .rsplit_once(':')?
        .1
        .parse::<std::num::NonZeroU16>()
        .ok()?
        .get();
    Some(FirewallPort {
        number,
        allow: number == bound
            && link != Link::Wifi
            && matches!(
                stream,
                StreamState::Ready | StreamState::Streaming | StreamState::Paused
            ),
    })
}

/// A UFW command the help offers to copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ufw {
    Status,
    Allow,
    Undo,
}

/// A rule matches a single private IPv4 address. DHCP can reassign it.
fn device_address(typed: &str) -> Option<std::net::Ipv4Addr> {
    typed
        .trim()
        .parse::<std::net::Ipv4Addr>()
        .ok()
        .filter(std::net::Ipv4Addr::is_private)
}

fn ufw_command(
    command: Ufw,
    device: Option<std::net::Ipv4Addr>,
    port: FirewallPort,
) -> Option<String> {
    let number = port.number;
    let rule = |verb: &str| {
        device.map(|ip| format!("sudo ufw {verb}allow in proto udp from {ip} to any port {number}"))
    };
    match command {
        Ufw::Status => Some("sudo ufw status".into()),
        Ufw::Allow if port.allow => rule(""),
        Ufw::Allow => None,
        Ufw::Undo => rule("delete "),
    }
}

/// Neither field is written to settings. Keep the port used to add a rule
/// separate from the port where the host can currently accept a connection.
#[derive(Clone, Default)]
struct FirewallHelp {
    open: bool,
    typed: String,
    original_port: Option<String>,
}

fn removal_port(typed: &str) -> Option<FirewallPort> {
    let value = typed.trim();
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(FirewallPort {
        number: value.parse::<std::num::NonZeroU16>().ok()?.get(),
        allow: false,
    })
}

/// A check mark belongs to the exact command copied. Editing either field
/// can change the command while the mark is still visible.
fn firewall_help(
    ui: &mut egui::Ui,
    port: FirewallPort,
    help: &mut FirewallHelp,
    copied: impl Fn(egui::Id) -> bool,
) -> Option<(egui::Id, String)> {
    let port_text = port.number.to_string();
    let about = trf(
        "Wi-Fi streaming needs inbound UDP port {port}. EternalMonitor can't tell whether a firewall blocks it.",
        &[("port", &port_text)],
    );
    if widgets::fold_row(ui, tr("Firewall on this PC"), &about, help.open).clicked() {
        help.open = !help.open;
    }
    let mut copy = None;
    widgets::fold(ui, "linux-firewall-steps", help.open, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let mut command = |ui: &mut egui::Ui, which: Ufw, device, port| {
            if let Some(text) = ufw_command(which, device, port) {
                let id = egui::Id::new(&text);
                let marked = copied(id);
                if marked {
                    ui.ctx().request_repaint_after(Duration::from_millis(400));
                }
                if command_row(ui, &text, marked) {
                    copy = Some((id, text));
                }
            }
        };
        widgets::wrapped(
            ui,
            tr("If you use UFW, check that it is active. If UFW reports that it is inactive, it isn't blocking the stream. EternalMonitor never changes your firewall."),
            muted,
        );
        command(ui, Ufw::Status, None, port);
        ui.add_space(6.0);
        let title = tr("Your iPad's address");
        widgets::wrapped(ui, title, strong);
        widgets::wrapped(
            ui,
            tr("On your iPad, open Settings > Wi-Fi and tap the info button next to the network. Use the IP Address shown there."),
            muted,
        );
        let field = ui.add(
            egui::TextEdit::singleline(&mut help.typed)
                .hint_text(egui::RichText::new("192.168.1.20").color(TEXT_FAINT))
                .margin(Margin::symmetric(10, 7))
                .desired_width(ui.available_width().min(220.0)),
        );
        widgets::automation_id_as(&field, "linux-firewall-address", title);
        let device = device_address(&help.typed);
        if device.is_none() && !help.typed.trim().is_empty() {
            widgets::wrapped(
                ui,
                tr("Enter one private IPv4 address, such as 192.168.1.20."),
                |text| muted(text).color(WARNING),
            );
        }
        if device.is_some() {
            if port.allow {
                widgets::wrapped(ui, tr("Allow streaming from this IP address"), muted);
                command(ui, Ufw::Allow, device, port);
                widgets::wrapped(ui, tr("The rule follows the IP address. Your router may give it to a different device later."), muted);
            }
            widgets::wrapped(ui, tr("To remove a rule you added, use the original IP address and port. Check both before running this command."), muted);
            let title = tr("Original UDP port");
            widgets::wrapped(ui, title, strong);
            let original = help.original_port.get_or_insert_with(|| port_text.clone());
            let input = ui.add(
                egui::TextEdit::singleline(original)
                    .margin(Margin::symmetric(10, 7))
                    .desired_width(ui.available_width().min(120.0)),
            );
            widgets::automation_id_as(&input, "linux-firewall-original-port", title);
            if let Some(previous) = removal_port(original) {
                command(ui, Ufw::Undo, device, previous);
            } else {
                widgets::wrapped(ui, tr("Enter a port number from 1 to 65535."), |t| {
                    muted(t).color(WARNING)
                });
            }
        }
        if port.allow && device.is_some() {
            ui.add_space(6.0);
            widgets::wrapped(
                ui,
                &trf(
                    "With another firewall, allow inbound UDP port {port} from this address only. Discovery is separate and uses multicast UDP 5353. If your iPad doesn't find this PC, type this PC's address on the iPad. Don't forward any port on your router.",
                    &[("port", &port_text)],
                ),
                muted,
            );
        }
        ui.add_space(11.0);
    });
    copy
}

/// A command in a box, with its Copy button. True when it was clicked.
fn command_row(ui: &mut egui::Ui, command: &str, copied: bool) -> bool {
    let (icon, tip) = if copied {
        (Icon::Check, tr("Copied"))
    } else {
        (Icon::Copy, tr("Copy command"))
    };
    let mut clicked = false;
    Frame::new()
        .fill(SURFACE_RAISED)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(8.0)
        .inner_margin(Margin {
            left: 10,
            right: 4,
            top: 4,
            bottom: 4,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let room = (ui.available_width() - 30.0 - 8.0).max(60.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(room, 30.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(room);
                        ui.add_space(6.0);
                        ui.add(egui::Label::new(mono(command, SMALL)).wrap());
                    },
                );
                ui.add_space(8.0);
                clicked = widgets::icon_button(ui, icon, tip).clicked();
            });
        });
    clicked
}

impl AnalyzerApp {
    fn firewall_help(&mut self, ui: &mut egui::Ui, port: FirewallPort) {
        let id = egui::Id::new("linux-firewall-help");
        let mut help: FirewallHelp = ui.data(|data| data.get_temp(id)).unwrap_or_default();
        let copied = |command| self.recently_copied(Copied::Ufw(command));
        if let Some((command, text)) = firewall_help(ui, port, &mut help, copied) {
            self.copy(ui.ctx(), Copied::Ufw(command), text);
        }
        ui.data_mut(|data| data.insert_temp(id, help));
    }
}

/// The rows, which scroll where the window is too low for them, and then keep
/// clear of the scroll bar.
fn results(ui: &mut egui::Ui, height: f32, rows: impl FnOnce(&mut egui::Ui)) {
    let scrolls = ui.id().with("results-scroll");
    let bar = match ui.data(|data| data.get_temp(scrolls)) {
        Some(true) => 14.0,
        _ => 0.0,
    };
    let part = egui::ScrollArea::vertical()
        .id_salt("connection-results")
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width() - bar);
            rows(ui);
            widgets::follow_focus(ui);
        });
    let now = part.content_size.y > part.inner_rect.height() + 0.5;
    ui.data_mut(|data| data.insert_temp(scrolls, now));
}

impl Check {
    fn beta_row(&mut self, ui: &mut egui::Ui, issue: &'static str, seen: &updates::Updater) {
        if self.beta.as_ref().is_some_and(|(key, _)| *key != issue) {
            self.beta = None;
        }
        let status = self.beta.as_ref().map(|(_, status)| status);
        let mut lookup = false;
        let beta_fixes = tr("Beta fixes");
        match status {
            Some(Beta::Looking { .. }) => {
                widgets::wrapped(ui, tr("Looking for a Beta fix…"), muted);
            }
            Some(Beta::NoMatch) => {
                widgets::wrapped(ui, tr("No Beta fix for this version yet."), muted);
            }
            Some(Beta::Available(version)) => {
                let text = trf(
                    "Beta {version} may help. Betas can have bugs.",
                    &[("version", version)],
                );
                let view = tr("View Beta");
                let width = widgets::button_width(ui, None, view);
                widgets::setting_row(ui, beta_fixes, &text, width, |ui| {
                    widgets::link(ui, view, BETA_PAGE);
                });
            }
            None | Some(Beta::Failed) => {
                let (text, label) = match status {
                    None => (
                        tr("Check for a test version that fixes this. Nothing installs by itself."),
                        tr("Check for a fix"),
                    ),
                    _ => (
                        tr("Couldn't check for a Beta fix. Is this PC online?"),
                        tr("Try again"),
                    ),
                };
                let width = widgets::button_width(ui, None, label);
                widgets::setting_row(ui, beta_fixes, text, width, |ui| {
                    lookup = widgets::button(ui, Tone::Secondary, None, label).clicked();
                });
            }
        }
        if lookup {
            let (tx, rx) = mpsc::channel();
            let highest = seen.highest_beta();
            let worker = std::thread::Builder::new()
                .name("beta-fix".into())
                .spawn(move || {
                    let _ = tx.send(updates::beta_fix(issue, highest.as_deref()));
                });
            self.beta = Some((
                issue,
                if worker.is_ok() {
                    Beta::Looking {
                        started: Instant::now(),
                        rx,
                    }
                } else {
                    Beta::Failed
                },
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run on a networked Windows machine in an isolated test process.
    /// Reads only. Does not start a stream or invoke repair actions.
    #[cfg(windows)]
    #[test]
    #[ignore = "reads this PC's network adapters, firewall policy and display driver"]
    fn native_connection_check() {
        let mut snap = StatsSnapshot::take();
        // A previous network's display address, with the current port.
        snap.listen_addr = "192.0.2.10:9876".into();
        firewall::watch(9876);
        for _ in 0..2 {
            let mut check = Check::start(&snap, &ListenOn::All);
            while check.poll() || check.pending.is_some() {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert_eq!(check.readings.address_present, Some(true));
            check
                .readings
                .apply_address(&ListenOn::All, &mut snap.listen_addr);
            assert_ne!(snap.listen_addr, "192.0.2.10:9876");
            assert!(snap.listen_addr.ends_with(":9876"));
            assert!(check.firewall_ready());
            let policy = firewall::latest().expect("read the active firewall policy");
            assert_eq!(policy.port, 9876);
            let driver = check
                .readings
                .driver
                .expect("read the display device state");
            println!("Firewall check completed. Display driver state is {driver:?}.");
        }
    }

    #[test]
    fn address_refresh_respects_newer_results_and_adapter_selection() {
        let before = "unknown:9888";
        let after = "192.0.2.83:9888";
        for (choice, current, expected) in [
            (ListenOn::All, before, after),
            (ListenOn::All, "192.0.2.7:9888", "192.0.2.7:9888"),
            (ListenOn::Tailscale, before, before),
            (ListenOn::Adapter("Ethernet".into()), before, before),
        ] {
            let mut displayed = current.to_owned();
            let mut readings = Readings {
                address_update: Some((before.to_owned(), after.to_owned())),
                ..Default::default()
            };
            readings.apply_address(&choice, &mut displayed);
            assert_eq!(displayed, expected);
            assert!(readings.address_update.is_none());
        }
    }

    #[test]
    fn queued_adapter_results_expire_while_the_window_is_minimized() {
        let before = "192.0.2.10:9876";
        let after = "192.0.2.11:9876";
        for (age, expected) in [(Duration::ZERO, after), (LIMIT, before)] {
            let (tx, rx) = mpsc::channel();
            let mut check = Check {
                started: Instant::now() - age,
                firewall_read: 0,
                pending: Some(rx),
                readings: Readings::default(),
                beta: None,
            };
            tx.send(Readings {
                address_present: Some(true),
                address_update: Some((before.into(), after.into())),
                ..Default::default()
            })
            .unwrap();
            check.poll();
            assert!(check.pending.is_none());
            let mut displayed = before.to_owned();
            check.readings.apply_address(&ListenOn::All, &mut displayed);
            assert_eq!(displayed, expected);
            assert_eq!(
                check.readings.address_present,
                (age < LIMIT).then_some(true)
            );
        }
    }

    #[test]
    fn beta_lookup_has_its_own_deadline_and_drops_late_results() {
        let (tx, rx) = mpsc::channel();
        let mut check = Check {
            started: Instant::now() - LIMIT,
            firewall_read: 0,
            pending: None,
            readings: Readings::default(),
            beta: Some((
                "second_screen_tasks",
                Beta::Looking {
                    started: Instant::now(),
                    rx,
                },
            )),
        };
        check.poll();
        let Some((_, Beta::Looking { started, .. })) = &mut check.beta else {
            panic!("stale adapter deadline canceled a new lookup");
        };
        *started -= LIMIT;
        check.poll();
        assert!(matches!(check.beta, Some((_, Beta::Failed))));
        assert!(tx.send(Ok(Some("1.0.0-beta.1".into()))).is_err());
    }

    #[test]
    fn mixed_networks_only_offer_a_repair_for_the_affected_address() {
        use firewall::{judge, Profile, Rule, PRIVATE, PUBLIC};
        let exe = std::path::Path::new(r"C:\Portable\Host.exe");
        let profiles = [PRIVATE, PUBLIC].map(|bit| Profile {
            bit,
            on: true,
            block_all_inbound: false,
        });
        let allow = |bit| Rule::unscoped(&exe.to_string_lossy(), true, bit);
        let ready = (State::Good, Action::None);
        let unclear = (State::Unknown, Action::None);
        let repair = (State::Attention, Action::Firewall(44510));
        for (rules, home, unknown) in [
            (vec![allow(PRIVATE)], ready, repair),
            (vec![allow(PUBLIC)], repair, repair),
            (
                vec![Rule::unscoped(r"C:\Other\Host.exe", true, PRIVATE)],
                repair,
                repair,
            ),
            (vec![allow(PRIVATE | PUBLIC)], ready, ready),
            (vec![], repair, repair),
        ] {
            for (active, expected) in [(&profiles[..1], home), (&profiles[..], unknown)] {
                let report = judge(active, &rules, exe, 44510, true, |_| None);
                let row = |link| {
                    let row = firewall_row(Some(&report), false, link);
                    (row.state, row.action)
                };
                assert_eq!(row(Link::Usb), unclear);
                assert_eq!(row(Link::Wifi), ready);
                // No completed frame has been reported yet.
                assert_eq!(row(Link::None), expected);
            }
        }
    }

    #[test]
    fn only_the_blocked_address_gets_a_warning_when_another_can_answer() {
        use firewall::{judge, Profile, Rule, Verdict, PUBLIC};
        for block_all_inbound in [true, false] {
            let profile = Profile {
                bit: PUBLIC,
                on: true,
                block_all_inbound,
            };
            let mut report = judge(
                &[profile],
                &[Rule::unscoped("Host.exe", false, PUBLIC)],
                std::path::Path::new("Host.exe"),
                44510,
                true,
                |_| None,
            );
            let home = |r: &firewall::Report| {
                in_the_way(StreamState::Ready, true, None, Some(r), cables(false, 0, 0)).unwrap()
            };
            let sole = home(&report);
            assert!(!sole.still_connects);
            assert_eq!(sole.title, tr("Your iPad can't reach this PC"));
            report
                .routes
                .push(([100, 64, 1, 2].into(), Verdict::Allowed));
            let mixed = home(&report);
            assert_eq!(mixed.action, sole.action);
            assert!(mixed.still_connects);
            assert_eq!(mixed.body, tr("It may be blocking your iPad"));
        }
    }

    #[test]
    fn a_partial_permission_offers_settings_without_hiding_the_code() {
        use firewall::{judge, Profile, Rule, PUBLIC};
        let mut allow = Rule::unscoped("Host.exe", true, PUBLIC);
        allow.interface_types = Some("Wireless".into());
        let profile = Profile {
            bit: PUBLIC,
            on: true,
            block_all_inbound: false,
        };
        let report = judge(
            &[profile],
            &[allow],
            std::path::Path::new("Host.exe"),
            44510,
            true,
            |_| None,
        );
        let way = in_the_way(
            StreamState::Ready,
            true,
            None,
            Some(&report),
            cables(false, 0, 0),
        )
        .unwrap();
        assert_eq!(way.action, Action::Security);
        assert!(way.still_connects);
    }

    #[test]
    fn only_a_block_on_every_available_network_takes_away_the_code() {
        use firewall::{judge, Profile, Rule, PRIVATE, PUBLIC};
        let exe = std::path::Path::new(r"C:\Current\Host.exe");
        let rules = [
            Rule::unscoped(&exe.to_string_lossy(), true, PRIVATE),
            Rule::unscoped(&exe.to_string_lossy(), false, PUBLIC),
        ];
        let profiles = [PUBLIC, PRIVATE].map(|bit| Profile {
            bit,
            on: true,
            block_all_inbound: false,
        });
        for active in [&profiles[..], &profiles[..1], &profiles[1..]] {
            let report = judge(active, &rules, exe, 2345, true, |_| None);
            for plugged in [0, 1] {
                let way = in_the_way(
                    StreamState::Ready,
                    true,
                    None,
                    Some(&report),
                    cables(false, plugged, plugged),
                );
                let all_blocked = active.len() == 1 && active[0].bit == PUBLIC;
                assert_eq!(way.is_none_or(|it| it.still_connects), !all_blocked);
            }
        }
    }

    #[test]
    fn missing_permission_has_a_repair_and_leaves_the_code_available() {
        use firewall::{judge, Profile, Rule, PRIVATE, PUBLIC};
        let public = Profile {
            bit: PUBLIC,
            on: true,
            block_all_inbound: false,
        };
        let exe = std::path::Path::new(r"C:\Current\Host.exe");
        for rules in [
            vec![],
            vec![Rule::unscoped(r"C:\Previous\Host.exe", true, PUBLIC)],
            vec![Rule::unscoped(r"C:\Current\Host.exe", true, PRIVATE)],
        ] {
            let report = judge(&[public], &rules, exe, 2345, true, |_| None);
            let row = firewall_row(Some(&report), false, Link::None);
            assert_eq!(row.action, Action::Firewall(2345));
            let home = in_the_way(
                StreamState::Ready,
                true,
                None,
                Some(&report),
                cables(true, 0, 0),
            )
            .unwrap();
            assert_eq!(home.action, row.action);
            assert!(home.still_connects);
            for link in [Link::Usb, Link::Wifi] {
                assert_eq!(
                    firewall_row(Some(&report), false, link).action,
                    Action::None
                );
            }
        }
    }

    #[test]
    fn security_settings_are_offered_when_only_windows_can_help() {
        use firewall::{judge, Profile, Rule, PRIVATE, PUBLIC};
        let public = Profile {
            bit: PUBLIC,
            on: true,
            block_all_inbound: false,
        };
        let private = Profile {
            bit: PRIVATE,
            ..public
        };
        let exe = std::path::Path::new(r"C:\Current\Host.exe");
        let rule = Rule::unscoped(&exe.to_string_lossy(), false, PUBLIC);
        let mixed = judge(&[public, private], &[rule], exe, 2345, true, |_| None);
        let row = firewall_row(Some(&mixed), false, Link::None);
        assert_eq!(row.action, Action::Security);
        let home = in_the_way(
            StreamState::Ready,
            true,
            None,
            Some(&mixed),
            cables(true, 0, 0),
        )
        .unwrap();
        assert!(home.still_connects);
        let off = judge(
            &[Profile {
                on: false,
                ..public
            }],
            &[],
            exe,
            2345,
            true,
            |_| None,
        );
        let row = firewall_row(Some(&off), false, Link::None);
        assert_eq!((row.state, row.action), (State::Unknown, Action::Security));
        assert!(in_the_way(
            StreamState::Ready,
            true,
            None,
            Some(&off),
            cables(true, 0, 0)
        )
        .is_none());
    }

    #[test]
    fn only_evidence_of_a_working_connection_gets_a_ready_label() {
        let port = network(StreamState::WaitingForPort, false, None, false, false);
        assert_eq!(port.state, State::Attention);
        assert!(!port.detail.contains("Another app"));
        assert_eq!(versions(false, None).state, State::Waiting);
        assert_eq!(versions(true, Some(OlderSide::Pc)).state, State::Good);
        assert_eq!(versions(false, Some(OlderSide::Pc)).state, State::Attention);
        assert_eq!(firewall_row(None, false, Link::None).state, State::Unknown);
        assert_eq!(firewall_row(None, true, Link::None).action, Action::None);
        // An iPad on the network got through, whatever the last reading said.
        for waiting in [false, true] {
            let through = firewall_row(None, waiting, Link::Wifi);
            assert_eq!((through.state, through.action), (State::Good, Action::None));
            // The cable doesn't use it: nothing to repair, and nothing known.
            let cable = firewall_row(None, waiting, Link::Usb);
            assert_eq!((cable.state, cable.action), (State::Unknown, Action::None));
        }
        assert_eq!(
            network(StreamState::Ready, true, None, false, false).state,
            State::Unknown
        );
        assert_eq!(
            network(StreamState::Ready, false, Some(true), false, false).state,
            State::Attention
        );
        assert_eq!(
            network(StreamState::Ready, true, Some(true), false, false).state,
            State::Good
        );
        assert_eq!(
            network(StreamState::Off, true, Some(true), false, false).action,
            Action::Start
        );
    }

    /// `devices` on the cable, of which `ipads` are certainly iPads.
    fn cables(reachable: bool, devices: usize, ipads: usize) -> Cables {
        let failed = !reachable && devices > 0;
        Cables {
            reachable,
            devices,
            ipads,
            say: if failed { Say::Failed } else { Say::Nothing },
            iphone: false,
        }
    }

    const FIX: Action = Action::Cable { fix: true };

    #[test]
    fn home_names_only_what_certainly_keeps_an_ipad_out() {
        let fine = cables(true, 0, 0);
        let ready = |online, cable| in_the_way(StreamState::Ready, online, None, None, cable);
        assert_eq!(ready(true, fine), None);
        for busy in [StreamState::Starting, StreamState::Recovering] {
            assert_eq!(in_the_way(busy, true, None, None, fine), None);
        }
        let off = in_the_way(StreamState::Off, true, None, None, fine).unwrap();
        assert_eq!((off.action, off.still_connects), (Action::Start, false));
        assert_eq!(ready(false, fine).unwrap().action, Action::Network);
        // The cable didn't connect: Wi-Fi works.
        for ipads in [0, 1] {
            let cable = ready(true, cables(false, 1, ipads)).unwrap();
            assert_eq!((cable.action, cable.still_connects), (FIX, true));
        }
        assert_eq!(ready(true, cables(false, 0, 0)), None, "nothing plugged in");
        // One thing at a time: the cable the user has plugged in first, and
        // then nothing says that Wi-Fi works meanwhile.
        let cable = ready(false, cables(false, 1, 1)).unwrap();
        assert_eq!((cable.action, cable.still_connects), (FIX, false));
        let off = in_the_way(StreamState::Off, true, None, None, cables(false, 1, 1)).unwrap();
        assert_eq!(off.action, Action::Start);
        // It may be a phone that charges: that hides nothing.
        let phone = ready(false, cables(false, 1, 0)).unwrap();
        assert_eq!(phone, ready(false, fine).unwrap());
        assert_eq!(phone, ready(false, cables(true, 1, 0)).unwrap());
        // Nobody is told to plug in a cable that is in and works.
        let plugged = ready(false, cables(true, 1, 1)).unwrap();
        assert_eq!(plugged.action, Action::Network);
        assert_ne!(plugged.body, phone.body);
        // The port is named once something certainly holds it.
        let waiting = |port| in_the_way(StreamState::WaitingForPort, true, port, None, fine);
        assert_eq!(waiting(None), None);
        let held = waiting(Some(("Title".into(), "Body".into()))).unwrap();
        assert_eq!((held.title.as_str(), held.action), ("Title", Action::Retry));
    }

    /// The stream first, then the picture, the network, and touch last: the
    /// code stays while only that is missing.
    #[test]
    fn a_mac_names_one_thing_at_a_time() {
        use Permission::{Accessibility, LocalNetwork, ScreenRecording};
        let way = |stream, online, permission| {
            mac_in_the_way(stream, false, online, None, permission, false, false)
                .map(|way| (way.action, way.still_connects))
        };
        let ready = StreamState::Ready;
        assert_eq!(way(ready, true, None), None);
        assert_eq!(way(StreamState::Starting, false, None), None);
        assert_eq!(
            way(StreamState::Off, false, Some(ScreenRecording)),
            Some((Action::Start, false))
        );
        assert_eq!(
            way(ready, false, Some(ScreenRecording)),
            Some((Action::Permission(ScreenRecording), false))
        );
        assert_eq!(
            way(ready, false, Some(Accessibility)),
            Some((Action::Network, false))
        );
        assert_eq!(
            way(ready, true, Some(Accessibility)),
            Some((Action::Permission(Accessibility), true))
        );
        assert_eq!(
            way(ready, true, Some(LocalNetwork)),
            Some((Action::Permission(LocalNetwork), false)),
            "a code would lead nowhere"
        );
        // After System Settings the app opens again, which only the picture
        // needs.
        let back = |permission| {
            mac_in_the_way(ready, false, true, None, Some(permission), true, false)
                .unwrap()
                .action
        };
        assert_eq!(back(ScreenRecording), Action::Reopen);
        assert_eq!(back(Accessibility), Action::Permission(Accessibility));
        // Nobody is told to plug in a cable that is in and works.
        let offline =
            |cabled| mac_in_the_way(ready, false, false, None, None, false, cabled).unwrap();
        assert_ne!(offline(true).body, offline(false).body);
        let held = Some(("Title".into(), "Body".into()));
        let port = |port| {
            mac_in_the_way(
                StreamState::WaitingForPort,
                false,
                true,
                port,
                None,
                false,
                false,
            )
        };
        // Off because of macOS' own menu is said, with the same way back.
        let off =
            |stopped| mac_in_the_way(StreamState::Off, stopped, true, None, None, false, false);
        let (stopped, off) = (off(true).unwrap(), off(false).unwrap());
        assert_eq!((stopped.action, off.action), (Action::Start, Action::Start));
        assert_ne!(stopped.title, off.title);
        assert_eq!(port(None), None);
        assert_eq!(port(held).unwrap().action, Action::Retry);
    }

    #[test]
    fn wifi_returning_replaces_a_still_connected_tunnel() {
        use crate::network::{Adapter, Kind};
        let card = |kind, ip: &str| Adapter {
            name: String::new(),
            kind,
            up: true,
            gateway: true,
            ipv4: vec![ip.parse().unwrap()],
        };
        let adapters = [card(Kind::Vpn, "10.8.0.2"), card(Kind::Wifi, "192.168.1.2")];
        let shown = replacement(&adapters, "10.8.0.2:2345", |port| {
            format!("10.8.0.2:{port}")
        });
        assert_eq!(shown.as_deref(), Some("192.168.1.2:2345"));
    }

    #[test]
    fn an_address_the_pc_still_has_is_kept() {
        let adapter = |up, ip: &str| crate::network::Adapter {
            name: String::new(),
            kind: crate::network::Kind::Other,
            up,
            gateway: false,
            ipv4: vec![ip.parse().unwrap()],
        };
        let adapters = [adapter(true, "192.0.2.10"), adapter(false, "192.0.2.11")];
        assert!(on_adapter(&adapters, "192.0.2.10:9876"));
        let vpn = |port| format!("198.51.100.7:{port}");
        assert_eq!(replacement(&adapters, "192.0.2.10:9876", vpn), None);
        for gone in ["192.0.2.11:9876", "192.0.2.12:9876", "unknown:9876"] {
            assert!(!on_adapter(&adapters, gone), "{gone}");
            let shown = replacement(&adapters, gone, vpn);
            assert_eq!(shown.as_deref(), Some("198.51.100.7:9876"), "{gone}");
        }
        assert_eq!(
            replacement(&adapters, "192.0.2.12:9876", |_| "192.0.2.12:9876".into()),
            None
        );
    }

    #[test]
    fn help_contains_only_the_status_and_problem_codes() {
        let text = summary(&[
            firewall_row(None, false, Link::None),
            versions(false, Some(OlderSide::Pc)),
            cable(false, false, cables(false, 1, 1)),
        ]);
        assert_eq!(
            text,
            "Connection check\nWindows Firewall: Not checked\nApp versions: Needs attention [version]\nUSB cable: Needs attention [usb_service]"
        );
    }

    #[test]
    fn cable_presence_is_not_evidence_of_a_usb_session() {
        let row = cable(false, true, cables(true, 1, 1));
        assert!(row.detail.contains("still uses Wi-Fi"));
        assert_eq!(row.state, State::Waiting);
        assert_eq!(
            cable(false, false, cables(false, 0, 0)).action,
            Action::None
        );
        assert_eq!(cable(false, true, cables(false, 1, 1)).action, FIX);
        assert_eq!(cable(true, false, cables(false, 1, 1)).state, State::Good);
    }

    #[test]
    fn a_linux_keyring_failure_never_offers_to_erase_pairings() {
        for older in [false, true] {
            let issue = no_list(Platform::Linux, NoList::Unreadable, older);
            assert_eq!(issue.action, Action::Reopen);
            assert_eq!(issue.still_connects, older);
            assert!(issue.body.contains("Secret Service"));
        }
    }

    #[test]
    fn linux_firewall_help_keeps_undo_but_only_opens_a_running_hosts_port() {
        use StreamState::*;
        let linux = Platform::Linux;
        let port = |state, link, addr| firewall_help_port(linux, state, link, addr, 19876).unwrap();
        for unbound in [0, 9876] {
            let shown =
                firewall_help_port(linux, Ready, Link::None, "192.168.48.10:19876", unbound)
                    .unwrap();
            assert!(
                !shown.allow,
                "running before our socket is bound must not offer an allow rule"
            );
        }
        assert_eq!(port(Ready, Link::None, "192.168.48.10:9876").number, 9876);
        for addr in ["192.168.48.10:19876", "unknown:19876"] {
            let waiting = port(Ready, Link::None, addr);
            let device = device_address("192.168.48.2");
            let undo = ufw_command(Ufw::Undo, device, waiting);
            assert!(undo.is_some());
            assert_eq!(
                waiting,
                FirewallPort {
                    number: 19876,
                    allow: true
                }
            );
            assert_eq!(port(Streaming, Link::Usb, addr), waiting);
            for state in [
                WaitingForPort,
                Starting,
                Recovering,
                ShuttingDown,
                Off,
                Streaming,
            ] {
                let link = if state == Streaming {
                    Link::Wifi
                } else {
                    Link::None
                };
                let shown = port(state, link, addr);
                assert_eq!(shown.number, 19876);
                assert!(!shown.allow);
                assert_eq!(ufw_command(Ufw::Allow, device, shown), None);
                assert_eq!(ufw_command(Ufw::Undo, device, shown), undo);
            }
        }
        for other in [Platform::Windows, Platform::Mac] {
            assert_eq!(
                firewall_help_port(other, Ready, Link::None, "192.168.48.10:9876", 9876),
                None
            );
        }
        for unknown in ["", "192.168.48.10", "192.168.48.10:0", "192.168.48.10:port"] {
            assert_eq!(
                firewall_help_port(linux, Ready, Link::None, unknown, 9876),
                None,
                "{unknown:?}"
            );
        }
    }

    #[test]
    fn a_rule_can_be_removed_after_the_listening_port_changes() {
        let original = removal_port(" 9876 ").unwrap();
        let ip = device_address("192.168.48.2");
        assert_eq!(
            ufw_command(Ufw::Undo, ip, original).as_deref(),
            Some("sudo ufw delete allow in proto udp from 192.168.48.2 to any port 9876")
        );
        assert!(ufw_command(Ufw::Allow, ip, original).is_none());
        for invalid in [
            "",
            "0",
            "65536",
            "9876/udp",
            "9876; echo",
            "9876\n1234",
            "+9876",
        ] {
            assert_eq!(removal_port(invalid), None);
        }
    }

    #[test]
    fn ufw_rules_name_one_private_device_and_the_actual_port() {
        let port = |number| FirewallPort {
            number,
            allow: true,
        };
        let device = device_address("192.168.48.2");
        assert_eq!(
            ufw_command(Ufw::Allow, device, port(19876)).as_deref(),
            Some("sudo ufw allow in proto udp from 192.168.48.2 to any port 19876")
        );
        assert_eq!(
            ufw_command(Ufw::Undo, device, port(19876)).as_deref(),
            Some("sudo ufw delete allow in proto udp from 192.168.48.2 to any port 19876")
        );
        assert_eq!(
            ufw_command(Ufw::Allow, device, port(9876)).as_deref(),
            Some("sudo ufw allow in proto udp from 192.168.48.2 to any port 9876")
        );
        assert_eq!(
            ufw_command(Ufw::Status, None, port(9876)).as_deref(),
            Some("sudo ufw status")
        );
        // No rule for any address but one device's.
        for which in [Ufw::Allow, Ufw::Undo] {
            assert_eq!(ufw_command(which, None, port(9876)), None);
        }
        for ok in ["10.0.0.5", " 172.16.0.9 ", "172.31.255.254", "192.168.1.20"] {
            assert!(device_address(ok).is_some(), "{ok:?}");
        }
        for unsafe_or_wrong in [
            "",
            " ",
            "any",
            "8.8.8.8",
            "100.64.0.1",
            "169.254.1.1",
            "127.0.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "172.32.0.1",
            "192.168.1.0/24",
            "192.168.100.100/24",
            "192.168.100.100:9876",
            "192.168.1.2/32",
            "192.168.1",
            "192.168.1.256",
            "192.168.001.2",
            "192.168.1.2:9876",
            "fe80::1",
            "192.168.1.2 to any",
            "192.168.1.2; sudo ufw disable",
            "192.168.1.2 && sudo ufw disable",
            "192.168.1.2\nsudo ufw disable",
            "$(id)",
            "`id`",
        ] {
            assert_eq!(device_address(unsafe_or_wrong), None, "{unsafe_or_wrong:?}");
        }
    }

    #[test]
    fn the_linux_local_network_row_claims_nothing_about_the_firewall() {
        let wifi = linux_local_network(Link::Wifi);
        assert_eq!((wifi.state, wifi.action), (State::Good, Action::None));
        let usb = linux_local_network(Link::Usb);
        assert_eq!(usb.state, State::Waiting);
        assert!(usb.detail.contains("cable") && usb.detail.contains("If this PC has a firewall"));
        let none = linux_local_network(Link::None);
        assert_eq!(none.state, State::Waiting);
        assert!(none.detail.contains("5353"), "{}", none.detail);
        for row in [wifi, usb, none] {
            assert_eq!(row.title, "Local network");
            assert_eq!(row.issue, None);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn firewall_help_follows_the_address_and_port_shown_now() {
        use crate::i18n::{activate, Lang};
        use egui_kittest::{kittest::Queryable, Harness};

        activate(Lang::En);
        let help = FirewallHelp {
            open: true,
            typed: "192.168.48.2".into(),
            original_port: Some("19876".into()),
        };
        let mut window = Harness::builder()
            .with_size(egui::vec2(560.0, 860.0))
            .build_ui_state(
                |ui, (help, last): &mut (FirewallHelp, Option<egui::Id>)| {
                    if ui.ctx().cumulative_frame_nr() == 0 {
                        super::super::theme::install(ui.ctx(), Lang::En);
                        return;
                    }
                    let port = FirewallPort { number: 9876, allow: true };
                    if let Some((id, text)) = firewall_help(ui, port, help, |id| *last == Some(id)) {
                        assert_eq!(text, "sudo ufw delete allow in proto udp from 192.168.48.2 to any port 19876");
                        *last = Some(id);
                    }
                },
                (help, None),
            );
        window.run_steps(5);
        window.get_by_label_contains("With another firewall");
        window
            .get_all_by_label("Copy command")
            .last()
            .unwrap()
            .click();
        window.run_steps(4);
        window.get_by_label("Copied");
        window.state_mut().0.original_port = Some("9876".into());
        window.run_steps(3);
        assert!(window.query_by_label("Copied").is_none());
        window.state_mut().0.original_port = Some("19876".into());
        window.state_mut().0.typed = "192.168.48.3".into();
        window.run_steps(3);
        assert!(window.query_by_label("Copied").is_none());
        for address in ["", "192.168.100.100/24", "8.8.8.8"] {
            window.state_mut().0.typed = address.into();
            window.run_steps(3);
            window.get_by_label("sudo ufw status");
            assert!(window.query_by_label_contains("sudo ufw allow").is_none());
            assert!(window.query_by_label_contains("sudo ufw delete").is_none());
            assert!(window
                .query_by_label_contains("With another firewall")
                .is_none());
        }
    }

    /// The help in each language, at the narrowest Check connection: closed,
    /// and open with a typed address, a wrong one and none.
    #[test]
    fn the_firewall_help_fits_a_small_window_in_every_language() {
        use crate::i18n::{self, Lang};
        const WIDTH: f32 = 256.0;
        let ctx = egui::Context::default();
        for lang in Lang::ALL {
            let shown = super::super::theme::install(&ctx, lang);
            i18n::activate(shown);
            for (open, typed, copied) in [
                (true, "192.168.48.2", None),
                (true, "192.168.48.2", Some(Ufw::Undo)),
                (true, "8.8.8.8", None),
                (true, "", Some(Ufw::Status)),
                (false, "", None),
            ] {
                let mut help = FirewallHelp {
                    open,
                    typed: typed.into(),
                    original_port: copied.map(|_| "9876".to_string()),
                };
                // The fonts are in from the second pass.
                for _ in 0..2 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(300.0, 2000.0),
                        )),
                        ..Default::default()
                    };
                    let mut output = ctx.run_ui(input, |ui| {
                        ui.set_max_width(WIDTH);
                        let drawn = ui
                            .scope(|ui| {
                                ui.set_max_width(WIDTH);
                                assert_eq!(
                                    firewall_help(
                                        ui,
                                        FirewallPort {
                                            number: 19876,
                                            allow: copied != Some(Ufw::Undo)
                                        },
                                        &mut help,
                                        |_| copied.is_some()
                                    ),
                                    None
                                );
                            })
                            .response
                            .rect;
                        assert!(
                            drawn.width() <= WIDTH + 0.5,
                            "{} {typed:?}: {} wide",
                            lang.code(),
                            drawn.width()
                        );
                    });
                    output.textures_delta.clear();
                }
                assert_eq!((help.open, help.typed.as_str()), (open, typed));
            }
        }
        i18n::activate(Lang::En);
    }

    #[test]
    fn inactive_driver_is_expected_and_unsupported_windows_gets_no_reinstall_loop() {
        let idle = |device| display(VddStatus::Inactive, VddTaskHealth::Ok, device, false, false);
        assert_eq!(idle(None).state, State::Unknown);
        assert_eq!(idle(Some(DeviceState::Problem(22))).state, State::Waiting);
        assert_eq!(idle(Some(DeviceState::Missing)).action, Action::Installer);
        let tasks = |unsupported| {
            display(
                VddStatus::TaskFailed,
                VddTaskHealth::TasksMissing,
                None,
                unsupported,
                false,
            )
        };
        assert_eq!(tasks(true).action, Action::None);
        assert_eq!(tasks(false).action, Action::Installer);
        assert!(summary(&[tasks(false)]).contains("[second_screen_tasks]"));
    }
}
