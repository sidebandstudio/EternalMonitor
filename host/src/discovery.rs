use std::collections::BTreeMap;
#[cfg(not(target_os = "macos"))]
use std::net::IpAddr;
use std::sync::Arc;
#[cfg(not(target_os = "macos"))]
use std::thread;
#[cfg(any(not(target_os = "macos"), test))]
use std::time::Duration;
#[cfg(any(not(target_os = "macos"), test))]
use std::time::Instant;

#[cfg(not(target_os = "macos"))]
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use parking_lot::Mutex;
#[cfg(not(target_os = "macos"))]
use tracing::{error, info, warn};

use crate::computer_name::{self, ComputerName};
#[cfg(not(target_os = "macos"))]
use crate::stats::PIPELINE_STATS;

pub(crate) const SERVICE_TYPE: &str = "_eternaldisplay._udp.local.";
const INSTANCE_NAME: &str = "EternalMonitor";
#[cfg(any(not(target_os = "macos"), test))]
const RE_ADVERT_INTERVAL: Duration = Duration::from_secs(60);
#[cfg(target_os = "linux")]
const AFTER_HANDOFF: Duration = Duration::from_secs(6);
/// A re-advertisement with the addresses of the last logged one is logged
/// once in this long, with how many there were. Every minute, it was one of
/// the most common lines in the uploads.
#[cfg(not(target_os = "macos"))]
const RE_ADVERT_LOG_INTERVAL: Duration = Duration::from_secs(3600);

/// Which re-advertisements get a log line.
#[cfg(not(target_os = "macos"))]
#[derive(Default)]
struct ReAdvertLog {
    last: Option<(Vec<IpAddr>, Instant)>,
    unchanged: u32,
}

#[cfg(not(target_os = "macos"))]
impl ReAdvertLog {
    /// For a re-advertisement of `addrs` at `now`: `Some(n)` to log it, where
    /// `n` is how many unchanged ones went unlogged before it.
    fn note(&mut self, mut addrs: Vec<IpAddr>, now: Instant) -> Option<u32> {
        addrs.sort();
        if let Some((last, logged)) = &self.last {
            if *last == addrs && now.duration_since(*logged) < RE_ADVERT_LOG_INTERVAL {
                self.unchanged += 1;
                return None;
            }
        }
        self.last = Some((addrs, now));
        Some(std::mem::take(&mut self.unchanged))
    }
}

/// Wake can leave the same address in place. In that case the daemon
/// sees no interface change and peers can miss its announcement.
#[cfg(not(target_os = "macos"))]
static REFRESH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(not(target_os = "macos"))]
pub(crate) fn network_changed() {
    #[cfg(windows)]
    crate::power::wake::invalidate();
    address_changed();
}

/// The shown address can change even without an IP event, for example
/// when the user selects a particular adapter in Settings.
#[cfg(not(target_os = "macos"))]
pub(crate) fn address_changed() {
    if let Some(watch) = WATCH.lock().as_mut() {
        *watch = Watch::checking(Instant::now());
    }
    REFRESH.store(true, std::sync::atomic::Ordering::Release);
    #[cfg(windows)]
    crate::firewall::network_changed();
}

#[cfg(not(target_os = "macos"))]
fn refresh_due(changed: &std::sync::atomic::AtomicBool, renamed: bool, elapsed: Duration) -> bool {
    changed.swap(false, std::sync::atomic::Ordering::AcqRel)
        || renamed
        || elapsed >= RE_ADVERT_INTERVAL
}

/// Registration is asynchronous. A successful enqueue alone doesn't
/// mean an announcement was made, much less that a device heard it.
#[cfg(any(not(target_os = "macos"), test))]
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Status {
    Checking,
    Ready,
    Failed,
}

#[cfg(any(not(target_os = "macos"), test))]
struct Watch {
    status: Status,
    until: Instant,
}

#[cfg(any(not(target_os = "macos"), test))]
impl Watch {
    fn checking(now: Instant) -> Self {
        Self {
            status: Status::Checking,
            until: now + Duration::from_secs(8),
        }
    }

    // Even a disconnected monitor can be followed by a wake or a change
    // of address. Don't depend on another event to end that check.
    fn status_at(&self, now: Instant) -> Status {
        if now >= self.until {
            Status::Failed
        } else {
            self.status
        }
    }

    fn update(&mut self, now: Instant, result: Option<bool>) {
        match result {
            Some(true) => {
                self.status = Status::Ready;
                self.until = now + RE_ADVERT_INTERVAL + Duration::from_secs(15);
            }
            Some(false) => self.status = Status::Failed,
            None => self.status = self.status_at(now),
        }
    }
}

/// mdns-sd reports a list of outgoing addresses on registration, and
/// "hostname:interface name" for individual announcements after probing.
#[cfg(any(windows, test))]
fn matches_interface(detail: &str, ip: std::net::Ipv4Addr, name: &str) -> bool {
    if let Some(list) = detail.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        list.split(',')
            .any(|s| s.trim().parse::<std::net::Ipv4Addr>() == Ok(ip))
    } else {
        !name.is_empty()
            && detail
                .split_once(':')
                .is_some_and(|(_, interface)| interface == name)
    }
}

#[cfg(windows)]
fn relevant(detail: &str) -> bool {
    let shown = PIPELINE_STATS.lock().listen_addr.clone();
    let Ok(addr) = shown.parse::<std::net::SocketAddrV4>() else {
        return false;
    };
    let ip = *addr.ip();
    if detail.starts_with('[') {
        return matches_interface(detail, ip, "");
    }
    crate::network::adapters().is_some_and(|cards| {
        cards.iter().any(|card| {
            card.up && card.ipv4.contains(&ip) && matches_interface(detail, ip, &card.name)
        })
    })
}

#[cfg(not(target_os = "macos"))]
static WATCH: Mutex<Option<Watch>> = Mutex::new(None);

pub(crate) fn failed() -> bool {
    #[cfg(not(target_os = "macos"))]
    return WATCH
        .lock()
        .as_ref()
        .is_some_and(|w| w.status_at(Instant::now()) == Status::Failed);
    #[cfg(target_os = "macos")]
    false
}

pub(crate) fn checking() -> bool {
    #[cfg(not(target_os = "macos"))]
    return WATCH
        .lock()
        .as_ref()
        .is_some_and(|w| w.status_at(Instant::now()) == Status::Checking);
    #[cfg(target_os = "macos")]
    false
}

#[cfg(not(target_os = "macos"))]
fn announced(result: Option<bool>) {
    let now = Instant::now();
    let ready = {
        let mut slot = WATCH.lock();
        let watch = slot.get_or_insert_with(|| Watch::checking(now));
        watch.update(now, result);
        watch.status == Status::Ready
    };
    PIPELINE_STATS.lock().mdns_active = ready;
}

#[cfg(not(target_os = "macos"))]
fn monitor(events: mdns_sd::Receiver<mdns_sd::DaemonEvent>) {
    use mdns_sd::{DaemonEvent, RecvTimeoutError};
    loop {
        // Check the deadline even when waking didn't change an address.
        let result = match events.recv_timeout(Duration::from_secs(1)) {
            Ok(DaemonEvent::IpAdd(_) | DaemonEvent::IpDel(_)) => {
                network_changed();
                None
            }
            Ok(DaemonEvent::Announce(_, detail)) => {
                #[cfg(windows)]
                let relevant = relevant(&detail);
                #[cfg(not(windows))]
                let relevant = {
                    let _ = detail;
                    true
                };
                (relevant && !REFRESH.load(std::sync::atomic::Ordering::Acquire)).then_some(true)
            }
            Ok(DaemonEvent::Error(_)) => Some(false),
            Err(RecvTimeoutError::Disconnected) => {
                announced(Some(false));
                return;
            }
            _ => None,
        };
        announced(result);
    }
}

/// Registers the EternalMonitor service on the local network via mDNS/DNS-SD
/// so the iOS app's NetworkScanner (NWBrowser) can discover it.
///
/// Also spawns a background thread that re-registers the service every 60s.
/// Some routers and clients suppress mDNS TTL refreshes; `register` is a
/// documented upsert in mdns-sd, so the refresh never takes the service off
/// the air (the old unregister-first cycle opened a ~1s discovery hole). It
/// also does so as soon as `computer` has another name, which only a TXT
/// entry carries: the instance and the host keep the network name.
///
/// `on_browse` runs each time another device on the network looks for PCs
/// running EternalMonitor, as an iPad does on its connect screen (see
/// [`watch_browsers`] and [`crate::gpu_wake`]).
///
/// Returns the `ServiceDaemon` handle — call [`say_goodbye`] on it at exit.
///
/// Not on a Mac, where macOS announces the service (`bonjour`).
#[cfg(not(target_os = "macos"))]
pub fn advertise_service(
    port: u16,
    computer: Arc<ComputerName>,
    on_browse: impl FnMut() + Send + 'static,
) -> Option<ServiceDaemon> {
    // The display fixture dials by address. Do not offer a second,
    // temporary PC to nearby devices that know the installed host.
    #[cfg(windows)]
    if crate::capture::dxgi::e2e_virtual_only() {
        return None;
    }
    let mdns = match ServiceDaemon::new() {
        Ok(d) => d,
        Err(e) => {
            announced(Some(false));
            error!(error = %e, "Failed to create mDNS daemon");
            return None;
        }
    };

    #[cfg(target_os = "linux")]
    {
        // NetworkScanner resolves IPv4 and the host binds an IPv4 socket.
        // Never let an IPv6-only or loopback response win the lookup.
        use mdns_sd::IfKind;
        if let Err(error) = mdns.disable_interface(vec![IfKind::IPv6, IfKind::LoopbackV4]) {
            warn!(%error, "Could not limit Linux discovery to IPv4 network interfaces");
        }
    }
    let (host, instance_name) = announced_names();
    let host_fqdn = format!("{host}.local.");

    let mut names_seen = 0;
    computer.wait_for_change(&mut names_seen, Duration::ZERO);
    let Some(service_info) = build_service_info(
        port,
        &host_fqdn,
        &instance_name,
        &computer.shown(),
        computer.proto(),
    ) else {
        announced(Some(false));
        return None;
    };

    #[cfg(target_os = "linux")]
    let mut last_bind = computer.bound();
    #[cfg(target_os = "linux")]
    let service_info = for_bind(service_info, last_bind);
    #[cfg(target_os = "linux")]
    let full_name = service_info.get_fullname().to_string();
    let events = mdns.monitor().ok();
    let initial_addrs: Vec<_> = service_info.get_addresses().iter().copied().collect();
    info!(
        service_type = SERVICE_TYPE,
        port,
        host = %host,
        instance = %instance_name,
        addrs = ?initial_addrs,
        "mDNS service registering"
    );
    if let Err(e) = mdns.register(service_info) {
        announced(Some(false));
        error!(error = %e, "Failed to register mDNS service");
        return None;
    }
    *WATCH.lock() = Some(Watch::checking(Instant::now()));
    let watching = events.and_then(|events| {
        thread::Builder::new()
            .name("mdns-status".into())
            .spawn(move || monitor(events))
            .ok()
    });
    if watching.is_none() {
        announced(Some(false));
    }
    watch_browsers(on_browse);
    *computer.mdns.lock() = Some(mdns.clone());

    let mdns_clone = mdns.clone();
    let host_fqdn_for_thread = host_fqdn.clone();
    let instance_for_thread = instance_name.clone();
    let mut log = ReAdvertLog::default();
    let mut last = Instant::now();
    // A delayed goodbye from the previous Linux binding can evict the
    // browse record. Send one further announcement after the handoff,
    // while continuing to process name and network changes normally.
    #[cfg(target_os = "linux")]
    let mut settle_at = Some(Instant::now() + AFTER_HANDOFF);
    thread::spawn(move || loop {
        let renamed = computer.wait_for_change(&mut names_seen, Duration::from_secs(2));
        #[cfg(target_os = "linux")]
        let renamed = if settle_at.is_some_and(|at| Instant::now() >= at) {
            settle_at = None;
            true
        } else {
            renamed
        };
        if !refresh_due(&REFRESH, renamed, last.elapsed()) {
            continue;
        }
        last = Instant::now();
        let Some(info) = build_service_info(
            port,
            &host_fqdn_for_thread,
            &instance_for_thread,
            &computer.shown(),
            computer.proto(),
        ) else {
            warn!("mDNS re-advertisement: failed to rebuild ServiceInfo");
            continue;
        };
        #[cfg(target_os = "linux")]
        let info = {
            let bound = computer.bound();
            if bound != last_bind {
                settle_at = Some(Instant::now() + AFTER_HANDOFF);
                // Retire stale answers only when the binding changes.
                *WATCH.lock() = Some(Watch::checking(Instant::now()));
                PIPELINE_STATS.lock().mdns_active = false;
                let _ = mdns_clone.unregister(&full_name);
                last_bind = bound;
            }
            for_bind(info, bound)
        };
        let addrs: Vec<_> = info.get_addresses().iter().copied().collect();
        // Plain upsert: the service stays continuously advertised (addresses
        // may have changed, e.g. DHCP renew or interface flap).
        match mdns_clone.register(info) {
            Ok(_) => {
                if let Some(unchanged) = log.note(addrs.clone(), Instant::now()) {
                    info!(addrs = ?addrs, unchanged, "mDNS re-advertisement");
                }
            }
            Err(error) => {
                announced(Some(false));
                warn!(error = %error, "mDNS re-advertisement register failed");
            }
        }
    });

    Some(mdns)
}

#[cfg(target_os = "linux")]
fn for_bind(mut service: ServiceInfo, ip: std::net::Ipv4Addr) -> ServiceInfo {
    use mdns_sd::IfKind;
    let interface = if ip.is_unspecified() {
        IfKind::IPv4
    } else {
        IfKind::Addr(ip.into())
    };
    service.set_interfaces(vec![interface]);
    service
}

/// Calls `on_browse` on a thread of its own each time a device that isn't
/// this PC asks the network for the service: a PTR or ANY question for
/// [`SERVICE_TYPE`]. The daemon's own events can't tell: it answers its own
/// probes too, at each registration and re-advertisement. Reads alongside
/// the daemon on the shared mDNS port and sends nothing.
#[cfg(windows)]
fn watch_browsers(mut on_browse: impl FnMut() + Send + 'static) {
    use socket2::{Domain, Protocol, Socket, Type};
    let group = std::net::Ipv4Addr::new(224, 0, 0, 251);
    let socket = (|| -> std::io::Result<std::net::UdpSocket> {
        let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
        socket.set_reuse_address(true)?;
        socket.bind(&std::net::SocketAddr::from(([0, 0, 0, 0], 5353)).into())?;
        let mut joined = 0;
        for address in own_ipv4() {
            joined += usize::from(socket.join_multicast_v4(&group, &address).is_ok());
        }
        if joined == 0 {
            socket.join_multicast_v4(&group, &std::net::Ipv4Addr::UNSPECIFIED)?;
        }
        Ok(socket.into())
    })();
    let socket = match socket {
        Ok(socket) => socket,
        Err(error) => {
            info!(%error, "Not watching for iPads looking for this PC");
            return;
        }
    };
    let _ = thread::Builder::new()
        .name("mdns-browsers".into())
        .spawn(move || {
            let mut packet = vec![0u8; MDNS_PACKET_MAX];
            let mut errors = 0u32;
            loop {
                match socket.recv_from(&mut packet) {
                    Ok((len, from)) => {
                        errors = 0;
                        if asks_for_service(&packet[..len]) && !is_own(from.ip()) {
                            on_browse();
                        }
                    }
                    Err(error) => {
                        let pause = after_receive_error(&error, errors);
                        errors = errors.saturating_add(1);
                        if errors.is_power_of_two() {
                            tracing::debug!(%error, errors, "mDNS browse watch: receive failed");
                        }
                        thread::sleep(pause);
                    }
                }
            }
        });
}

/// The largest mDNS message (RFC 6762 section 17). A longer datagram fails
/// the receive with WSAEMSGSIZE, and is dropped.
#[cfg(windows)]
const MDNS_PACKET_MAX: usize = 9000;

/// How long the browse watch pauses after a receive error, the `in_a_row`th
/// since the last packet. It never stops: one oversized or reset datagram
/// had ended it until the app restarted. Errors that pass (an oversized
/// datagram, a reset from an ICMP reply, an interruption) go on at once, a
/// few in a row; anything else, or more, waits longer each time, up to a
/// minute.
#[cfg(any(windows, test))]
fn after_receive_error(error: &std::io::Error, in_a_row: u32) -> Duration {
    use std::io::ErrorKind;
    const WSAEMSGSIZE: i32 = 10040;
    let passing = matches!(
        error.kind(),
        ErrorKind::Interrupted
            | ErrorKind::WouldBlock
            | ErrorKind::TimedOut
            | ErrorKind::ConnectionReset
    ) || error.raw_os_error() == Some(WSAEMSGSIZE);
    if passing && in_a_row < 8 {
        return Duration::ZERO;
    }
    (Duration::from_millis(100) * 2u32.pow(in_a_row.min(10))).min(Duration::from_secs(60))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn watch_browsers(_on_browse: impl FnMut() + Send + 'static) {}

/// This PC's IPv4 addresses.
#[cfg(windows)]
fn own_ipv4() -> Vec<std::net::Ipv4Addr> {
    crate::network::adapters()
        .unwrap_or_default()
        .into_iter()
        .filter(|adapter| adapter.up)
        .flat_map(|adapter| adapter.ipv4)
        .collect()
}

/// Whether a query came from this PC: its own daemon, or another program on it.
#[cfg(windows)]
fn is_own(address: IpAddr) -> bool {
    address.is_loopback()
        || match address {
            IpAddr::V4(address) => own_ipv4().contains(&address),
            IpAddr::V6(_) => false,
        }
}

/// Whether `packet` is a DNS query (not a response) with a PTR or ANY
/// question for [`SERVICE_TYPE`], as a device browsing for EternalMonitor
/// PCs sends.
#[cfg(any(windows, test))]
pub(crate) fn asks_for_service(packet: &[u8]) -> bool {
    const PTR: u16 = 12;
    const ANY: u16 = 255;
    let u16_at = |at: usize| -> Option<u16> {
        Some(u16::from_be_bytes([*packet.get(at)?, *packet.get(at + 1)?]))
    };
    let (Some(flags), Some(questions)) = (u16_at(2), u16_at(4)) else {
        return false;
    };
    if flags & 0x8000 != 0 {
        return false;
    }
    let wanted = SERVICE_TYPE.trim_end_matches('.');
    let mut at = 12;
    for _ in 0..questions {
        let Some((name, next)) = dns_name(packet, at) else {
            return false;
        };
        let Some(kind) = u16_at(next) else {
            return false;
        };
        if (kind == PTR || kind == ANY) && name.eq_ignore_ascii_case(wanted) {
            return true;
        }
        at = next + 4;
    }
    false
}

/// The dotted name at `at`, following compression pointers, and where the
/// record goes on after it. None if it is malformed or loops.
#[cfg(any(windows, test))]
fn dns_name(packet: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut after = None;
    for _ in 0..32 {
        let len = *packet.get(at)? as usize;
        if len == 0 {
            return Some((name, after.unwrap_or(at + 1)));
        }
        if len & 0xC0 == 0xC0 {
            let target = ((len & 0x3F) << 8) | *packet.get(at + 1)? as usize;
            after.get_or_insert(at + 2);
            at = target;
            continue;
        }
        let label = packet.get(at + 1..at + 1 + len)?;
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(std::str::from_utf8(label).ok()?);
        at += 1 + len;
    }
    None
}

/// Send mDNS goodbye packets and stop the daemon. Called on the way out so
/// iPads drop the host from their scan list promptly instead of waiting for
/// the TTL to lapse. The short grace period lets the goodbyes hit the wire —
/// `std::process::exit` would otherwise cut them off.
#[cfg(not(target_os = "macos"))]
pub fn say_goodbye(mdns: ServiceDaemon) {
    if mdns.shutdown().is_ok() {
        thread::sleep(Duration::from_millis(300));
        info!("mDNS goodbye sent");
    }
}

/// Anybody can announce as many names as they like.
#[cfg(not(target_os = "macos"))]
const MAX_NEARBY: usize = 64;

#[cfg(not(target_os = "macos"))]
fn heard(found: &mut BTreeMap<String, String>, instance: String, name: String) {
    if found.len() < MAX_NEARBY || found.contains_key(&instance) {
        found.insert(instance, name);
    }
}

/// The names of the other computers announced near by, looked for until this
/// is dropped. Only while someone picks a name: it is a question to every
/// device on the network. A Mac doesn't look; the iPad's list tells twins
/// apart there.
pub struct NearbyNames {
    /// Instance → name.
    found: Arc<Mutex<BTreeMap<String, String>>>,
    #[cfg(not(target_os = "macos"))]
    mdns: Option<ServiceDaemon>,
}

impl NearbyNames {
    pub fn look(computer: &ComputerName) -> Self {
        let found: Arc<Mutex<BTreeMap<String, String>>> = Arc::default();
        let test_names = computer.test_nearby();
        #[cfg(not(target_os = "macos"))]
        let mdns = computer
            .mdns
            .lock()
            .clone()
            .filter(|_| test_names.is_none());
        if let Some(names) = test_names {
            *found.lock() = names.into_iter().map(|name| (name.clone(), name)).collect();
        }
        #[cfg(not(target_os = "macos"))]
        if let Some(events) = mdns.as_ref().and_then(|m| m.browse(SERVICE_TYPE).ok()) {
            let found = found.clone();
            let own = hostname().map(|host| format!("{INSTANCE_NAME} ({host})"));
            thread::spawn(move || {
                for event in events.iter() {
                    match event {
                        ServiceEvent::ServiceResolved(service) => {
                            let instance = instance_of(&service.fullname);
                            if own.as_ref() != Some(&instance) {
                                let name = service.get_property_val_str("name");
                                let name = shown_name(&instance, name);
                                heard(&mut found.lock(), instance, name);
                            }
                        }
                        ServiceEvent::ServiceRemoved(_, fullname) => {
                            found.lock().remove(&instance_of(&fullname));
                        }
                        ServiceEvent::SearchStopped(_) => break,
                        _ => {}
                    }
                }
            });
        }
        Self {
            found,
            #[cfg(not(target_os = "macos"))]
            mdns,
        }
    }

    /// Whether another computer goes by `name`.
    pub fn has(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.found
            .lock()
            .values()
            .any(|other| other.to_lowercase() == name)
    }
}

#[cfg(not(target_os = "macos"))]
impl Drop for NearbyNames {
    fn drop(&mut self) {
        if let Some(mdns) = &self.mdns {
            let _ = mdns.stop_browse(SERVICE_TYPE);
        }
    }
}

/// The instance's name in a service's full name.
#[cfg(not(target_os = "macos"))]
fn instance_of(fullname: &str) -> String {
    let instance = fullname.strip_suffix(SERVICE_TYPE).unwrap_or(fullname);
    mdns_sd::instance_name_unescaped(instance.trim_end_matches('.'))
}

/// What iPads call the computer that announces `instance` and, since 0.4,
/// `name`.
#[cfg(not(target_os = "macos"))]
fn shown_name(instance: &str, name: Option<&str>) -> String {
    let name = name.map(computer_name::clean).filter(|n| !n.is_empty());
    name.unwrap_or_else(|| {
        let network = instance
            .strip_prefix(INSTANCE_NAME)
            .and_then(|rest| rest.trim().strip_prefix('('))
            .and_then(|rest| rest.strip_suffix(')'));
        network.unwrap_or(instance).to_string()
    })
}

/// This computer's name, and what the service is called in Bonjour.
pub(crate) fn announced_names() -> (String, String) {
    let host = hostname().unwrap_or_else(|| "eternal-host".to_string());
    let instance_name = format!("{INSTANCE_NAME} ({host})");
    (host, instance_name)
}

/// What the service says about itself in its TXT record. `name` is the one
/// iPads show, `proto` the newest protocol it speaks.
pub(crate) fn txt_entries<'a>(name: &'a str, proto: &'a str) -> [(&'static str, &'a str); 4] {
    [
        ("version", env!("CARGO_PKG_VERSION")),
        ("proto", proto),
        ("platform", computer_name::platform()),
        ("name", name),
    ]
}

#[cfg(not(target_os = "macos"))]
fn build_service_info(
    port: u16,
    host_fqdn: &str,
    instance_name: &str,
    name: &str,
    proto: &str,
) -> Option<ServiceInfo> {
    match ServiceInfo::new(
        SERVICE_TYPE,
        instance_name,
        host_fqdn,
        "",
        port,
        &txt_entries(name, proto)[..],
    )
    .map(|info| info.enable_addr_auto())
    {
        Ok(info) => Some(info),
        Err(e) => {
            error!(error = %e, "Failed to create mDNS ServiceInfo");
            None
        }
    }
}

/// The longest computer name that is announced, in bytes. The service is
/// called "EternalMonitor (name)", and a name in DNS holds 63 bytes; this
/// leaves room for the " (2)" of a second one with the same name.
const MAX_HOSTNAME: usize = 63 - "EternalMonitor ()".len() - " (2)".len();

/// This computer's name, as iPads list it: cut where a longer one couldn't
/// be announced. Windows' names have 15 characters at most.
pub fn hostname() -> Option<String> {
    full_hostname().map(announceable)
}

fn announceable(mut name: String) -> String {
    name.truncate(name.floor_char_boundary(MAX_HOSTNAME));
    name
}

#[cfg(test)]
thread_local! {
    /// The computer's name in this test.
    pub(crate) static TEST_HOSTNAME: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// This computer's whole name.
pub(crate) fn full_hostname() -> Option<String> {
    #[cfg(test)]
    if let Some(name) = TEST_HOSTNAME.with_borrow(Clone::clone) {
        return Some(name);
    }
    let name = std::env::var("COMPUTERNAME").ok();
    #[cfg(target_os = "macos")]
    let name = name.or_else(mac_name);
    name.or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(system_hostname)
        .filter(|name| !name.is_empty())
}

/// This Mac's name in System Settings, such as "Studio MacBook Pro". Its host
/// name is another one, which macOS changes by itself. Read once: a device
/// must hear the same name in Bonjour and when it connects.
#[cfg(target_os = "macos")]
fn mac_name() -> Option<String> {
    use objc2_core_foundation::{CFRetained, CFString};
    #[link(name = "SystemConfiguration", kind = "framework")]
    extern "C-unwind" {
        fn SCDynamicStoreCopyComputerName(
            store: *const std::ffi::c_void,
            encoding: *mut u32,
        ) -> *mut CFString;
    }
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        // SAFETY: both arguments may be null; the caller owns the string.
        let name = unsafe {
            let name = SCDynamicStoreCopyComputerName(std::ptr::null(), std::ptr::null_mut());
            CFRetained::from_raw(std::ptr::NonNull::new(name)?)
        };
        Some(name.to_string()).filter(|name| !name.is_empty())
    })
    .clone()
}

/// The system's host name, without `.local`.
#[cfg(unix)]
pub(crate) fn system_hostname() -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: the buffer is valid for its length; gethostname writes a
    // NUL-terminated name into it, truncated if needed.
    if unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } != 0 {
        return None;
    }
    let end = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
    let name = std::str::from_utf8(&buffer[..end]).ok()?;
    let name = name.strip_suffix(".local").unwrap_or(name);
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(not(unix))]
fn system_hostname() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A DNS packet with one question per `(name, type)`.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn bonjour_keeps_the_service_and_version_the_ipad_looks_for() {
        // NetworkScanner browses this type and reads the version from TXT.
        // The minute refresh must recreate the same instance, including
        // automatic address updates after the PC changes networks.
        for port in [9876, 54321] {
            let info = build_service_info(
                port,
                "test-pc.local.",
                "EternalMonitor (test-pc)",
                "Main PC \u{1F5A5}",
                "3",
            )
            .expect("the host can construct a Bonjour record");
            assert_eq!(info.get_property_val_str("name"), Some("Main PC \u{1F5A5}"));
            assert_eq!(
                info.get_fullname(),
                "EternalMonitor (test-pc)._eternaldisplay._udp.local."
            );
            assert_eq!(info.get_hostname(), "test-pc.local.");
            assert_eq!(info.get_port(), port);
            assert!(info.is_addr_auto());
            assert_eq!(info.get_property_val_str("proto"), Some("3"));
            assert_eq!(
                info.get_property_val_str("version"),
                Some(env!("CARGO_PKG_VERSION"))
            );
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_computer_near_by_goes_by_its_name_or_by_its_network_name() {
        let instance = instance_of("EternalMonitor (DESK\\.PC)._eternaldisplay._udp.local.");
        assert_eq!(instance, "EternalMonitor (DESK.PC)");
        assert_eq!(shown_name(&instance, None), "DESK.PC");
        assert_eq!(shown_name(&instance, Some(" \u{202e}")), "DESK.PC");
        assert_eq!(shown_name(&instance, Some("Main  PC")), "Main PC");

        let computer = ComputerName::default();
        computer.set_test_nearby(&["Main PC"]);
        let nearby = NearbyNames::look(&computer);
        assert!(nearby.has("main pc") && !nearby.has("Main"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn only_so_many_names_near_by_are_kept() {
        let mut found = BTreeMap::new();
        for n in 0..1_000 {
            heard(&mut found, n.to_string(), "PC".into());
        }
        assert_eq!(found.len(), MAX_NEARBY);
        heard(&mut found, "0".into(), "Renamed".into());
        assert_eq!(found["0"], "Renamed");
    }

    fn query(flags: u16, questions: &[(&str, u16)]) -> Vec<u8> {
        let mut packet = vec![0, 0];
        packet.extend_from_slice(&flags.to_be_bytes());
        packet.extend_from_slice(&(questions.len() as u16).to_be_bytes());
        packet.extend_from_slice(&[0; 6]);
        for (name, kind) in questions {
            for label in name.split('.') {
                packet.push(label.len() as u8);
                packet.extend_from_slice(label.as_bytes());
            }
            packet.push(0);
            packet.extend_from_slice(&kind.to_be_bytes());
            packet.extend_from_slice(&[0x80, 1]);
        }
        packet
    }

    #[test]
    fn a_browse_for_the_service_is_told_from_other_mdns_traffic() {
        let ours = "_eternaldisplay._udp.local";
        assert!(asks_for_service(&query(0, &[(ours, 12)])));
        assert!(asks_for_service(&query(
            0,
            &[("_airplay._tcp.local", 12), (ours, 12)]
        )));
        assert!(asks_for_service(&query(
            0,
            &[("_EternalDisplay._UDP.local", 255)]
        )));
        assert!(!asks_for_service(&query(0, &[("_airplay._tcp.local", 12)])));
        assert!(!asks_for_service(&query(0, &[(ours, 1)])), "an A question");
        assert!(
            !asks_for_service(&query(0x8400, &[(ours, 12)])),
            "a response"
        );
        // A second question that points back into the first name.
        let mut packet = query(0, &[("_airplay._tcp.local", 12)]);
        packet[5] = 2;
        packet.extend_from_slice(&[15]);
        packet.extend_from_slice(b"_eternaldisplay");
        packet.extend_from_slice(&[4]);
        packet.extend_from_slice(b"_udp");
        // "local" is at offset 12 + 1 + 8 + 1 + 4 = 26.
        packet.extend_from_slice(&[0xC0, 26, 0, 12, 0, 1]);
        assert!(asks_for_service(&packet));
    }

    #[test]
    fn a_receive_error_never_ends_the_browse_watch() {
        use std::io::{Error, ErrorKind};
        let oversized = Error::from_raw_os_error(10040);
        let reset = Error::from(ErrorKind::ConnectionReset);
        let interrupted = Error::from(ErrorKind::Interrupted);
        for error in [&oversized, &reset, &interrupted] {
            assert_eq!(after_receive_error(error, 0), Duration::ZERO, "{error}");
            assert_eq!(after_receive_error(error, 7), Duration::ZERO, "{error}");
            assert!(
                after_receive_error(error, 8) > Duration::ZERO,
                "{error} keeps coming"
            );
        }
        let other = Error::from(ErrorKind::PermissionDenied);
        let pauses: Vec<Duration> = (0..20).map(|n| after_receive_error(&other, n)).collect();
        assert!(pauses[0] > Duration::ZERO);
        assert!(
            pauses.windows(2).all(|pair| pair[0] <= pair[1]),
            "{pauses:?}"
        );
        assert_eq!(*pauses.last().unwrap(), Duration::from_secs(60));
    }

    #[test]
    fn a_malformed_or_looping_packet_is_not_a_browse() {
        assert!(!asks_for_service(&[]));
        assert!(!asks_for_service(&[0; 11]));
        let full = query(0, &[("_eternaldisplay._udp.local", 12)]);
        for cut in 12..full.len() - 4 {
            assert!(!asks_for_service(&full[..cut]), "cut at {cut}");
        }
        // A pointer to itself.
        let mut looping = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        looping.extend_from_slice(&[0xC0, 12, 0, 12, 0, 1]);
        assert!(!asks_for_service(&looping));
    }

    /// The service pins no address: mdns-sd advertises every interface's,
    /// Wi-Fi and Tailscale alike. The Address row's ranking never reaches it.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn every_address_is_advertised() {
        let info = build_service_info(9876, "PC.local.", "EternalMonitor (PC)", "PC", "2").unwrap();
        assert!(info.is_addr_auto());
        assert!(info.get_addresses().is_empty());
    }

    #[test]
    fn discovery_waits_for_new_evidence_after_a_change() {
        let start = Instant::now();
        let mut watch = Watch::checking(start);
        watch.update(start, Some(true));
        assert_eq!(watch.status, Status::Ready);
        watch.update(start + Duration::from_secs(75), None);
        assert_eq!(watch.status, Status::Failed);
        let back = start + Duration::from_secs(90);
        watch = Watch::checking(back);
        watch.update(back + Duration::from_secs(7), None);
        assert_eq!(watch.status, Status::Checking);
        watch.update(back + Duration::from_secs(8), None);
        assert_eq!(watch.status, Status::Failed);
    }

    #[test]
    fn checking_expires_even_if_the_monitor_has_stopped() {
        let start = Instant::now();
        let watch = Watch::checking(start);
        assert_eq!(
            watch.status_at(start + Duration::from_secs(8)),
            Status::Failed
        );
    }

    #[test]
    fn a_tunnel_announcement_cannot_clear_a_wifi_timeout_or_finish_a_recheck() {
        let start = Instant::now();
        let at = |sec| start + Duration::from_secs(sec);
        let ip = std::net::Ipv4Addr::new(192, 168, 1, 2);
        let announcement = |detail| matches_interface(detail, ip, "home").then_some(true);
        let mut watch = Watch::checking(start);
        watch.update(start, announcement("monitor:home"));
        assert_eq!(watch.status, Status::Ready);
        watch.update(at(75), None);
        assert_eq!(watch.status, Status::Failed);
        watch.update(at(76), announcement("monitor:tunnel"));
        assert_eq!(watch.status, Status::Failed);
        // IP added, then deleted. Each change starts a new check.
        for change in [77, 83] {
            watch = Watch::checking(at(change));
            watch.update(at(change + 1), announcement("monitor:tunnel"));
            assert_eq!(watch.status, Status::Checking);
        }
        watch.update(at(85), announcement("monitor:home"));
        assert_eq!(watch.status, Status::Ready);
    }

    #[test]
    fn announcements_match_whole_addresses_or_interface_names() {
        let ip = std::net::Ipv4Addr::new(192, 168, 1, 2);
        assert!(matches_interface("[100.64.0.1, 192.168.1.2]", ip, "Wi-Fi"));
        assert!(!matches_interface("[192.168.1.20]", ip, "Wi-Fi"));
        assert!(matches_interface("host.local.:Wi-Fi", ip, "Wi-Fi"));
        assert!(!matches_interface("host.local.:Wi-Fi 2", ip, "Wi-Fi"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn wake_or_new_addresses_bring_the_next_announcement_forward() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let changed = AtomicBool::new(false);
        let soon = Duration::from_secs(2);
        assert!(!refresh_due(&changed, false, soon));
        for _ in 0..3 {
            changed.store(true, Ordering::Release);
        }
        assert!(refresh_due(&changed, false, soon));
        assert!(!refresh_due(&changed, false, soon));
        assert!(refresh_due(&changed, true, soon));
        assert!(refresh_due(&changed, false, RE_ADVERT_INTERVAL));
    }

    /// The minute's re-advertisement is logged when its addresses change and
    /// otherwise once an hour, with the count since the last line.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn unchanged_re_advertisements_are_logged_hourly() {
        let start = Instant::now();
        let minute = |n: u32| start + RE_ADVERT_INTERVAL * n;
        let wifi: IpAddr = "192.0.2.10".parse().unwrap();
        let usb: IpAddr = "198.51.100.1".parse().unwrap();
        let mut log = ReAdvertLog::default();
        assert_eq!(log.note(vec![], minute(1)), Some(0));
        let logged: Vec<_> = (2..=121)
            .filter_map(|n| log.note(vec![], minute(n)).map(|c| (n, c)))
            .collect();
        assert_eq!(logged, [(61, 59), (121, 59)]);
        // A new address list is logged at once; the order doesn't matter.
        assert_eq!(log.note(vec![wifi, usb], minute(122)), Some(0));
        assert_eq!(log.note(vec![usb, wifi], minute(123)), None);
        assert_eq!(log.note(vec![wifi], minute(124)), Some(1));
    }
}
