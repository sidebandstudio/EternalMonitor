//! Prefer a live home network for the Address row and the QR code. A
//! specific Listen on choice takes precedence over automatic selection.
//!
//! The startup line counts the addresses by kind. It never logs an address or
//! an adapter's name: uploads carry it, and adapter names can name the user
//! or the PC.
use std::net::{IpAddr, Ipv4Addr};
#[cfg(any(windows, test))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tracing::info;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Wifi,
    Ethernet,
    /// Hyper-V (WSL, Docker), VirtualBox and VMware switches.
    Virtual,
    /// VPN and tunnel adapters.
    Vpn,
    Other,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Wifi => "wifi",
            Kind::Ethernet => "ethernet",
            Kind::Virtual => "virtual",
            Kind::Vpn => "vpn",
            Kind::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    /// The name Windows shows for it, such as "Wi-Fi". Never logged.
    pub name: String,
    pub kind: Kind,
    pub up: bool,
    /// Has a default gateway: it leads to a real network.
    pub gateway: bool,
    pub ipv4: Vec<Ipv4Addr>,
}

/// Which network the stream listens on (Settings > Advanced).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenOn {
    /// Every network, as always.
    #[default]
    All,
    /// One network adapter, by its name.
    Adapter(String),
    /// Tailscale's address alone.
    Tailscale,
}

impl ListenOn {
    /// For the log, which never names an adapter.
    pub fn label(&self) -> &'static str {
        match self {
            ListenOn::All => "all",
            ListenOn::Adapter(_) => "adapter",
            ListenOn::Tailscale => "tailscale",
        }
    }
}

/// Tailscale's adapter: a VPN with an address in its 100.64/10 range.
fn tailscale_ip(adapter: &Adapter) -> Option<Ipv4Addr> {
    let cgnat = |ip: &Ipv4Addr| ip.octets()[0] == 100 && ip.octets()[1] & 0xC0 == 64;
    (adapter.kind == Kind::Vpn)
        .then(|| adapter.ipv4.iter().copied().find(cgnat))
        .flatten()
}

/// The address to listen on for `choice`: unspecified for All, `None` when
/// the chosen network isn't connected.
pub fn listen_ip(choice: &ListenOn, adapters: &[Adapter]) -> Option<Ipv4Addr> {
    let up = adapters.iter().filter(|adapter| adapter.up);
    match choice {
        ListenOn::All => Some(Ipv4Addr::UNSPECIFIED),
        ListenOn::Adapter(name) => up
            .filter(|adapter| adapter.name == *name)
            .flat_map(|adapter| &adapter.ipv4)
            .copied()
            .min_by_key(|ip| ip.is_link_local()),
        ListenOn::Tailscale => up.filter_map(tailscale_ip).next(),
    }
}

/// The address to listen on now. A chosen network that isn't connected
/// gives loopback: nothing on the network reaches the stream, and USB, which
/// doesn't use this address, still works.
pub fn listen_ip_now(choice: &ListenOn) -> Ipv4Addr {
    if *choice == ListenOn::All {
        return Ipv4Addr::UNSPECIFIED;
    }
    listed()
        .and_then(|adapters| listen_ip(choice, &adapters))
        .unwrap_or(Ipv4Addr::LOCALHOST)
}

/// What the Listen on choice offers now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListenChoices {
    /// Adapters that are up, with a name and an address, not loopback.
    pub adapters: Vec<(String, Ipv4Addr)>,
    /// Tailscale's address, while it is connected.
    pub tailscale: Option<Ipv4Addr>,
}

impl ListenChoices {
    /// The address `choice` listens on now; unspecified for All.
    pub fn ip(&self, choice: &ListenOn) -> Option<Ipv4Addr> {
        match choice {
            ListenOn::All => Some(Ipv4Addr::UNSPECIFIED),
            ListenOn::Adapter(name) => self
                .adapters
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, ip)| *ip),
            ListenOn::Tailscale => self.tailscale,
        }
    }
}

pub fn listen_choices() -> ListenChoices {
    let adapters = listed().unwrap_or_default();
    let mut named: Vec<_> = adapters
        .iter()
        .filter(|adapter| !adapter.name.is_empty())
        .filter_map(|adapter| {
            let ip = listen_ip(&ListenOn::Adapter(adapter.name.clone()), &adapters)?;
            (!ip.is_loopback()).then(|| (adapter.name.clone(), ip))
        })
        .collect();
    named.sort();
    named.dedup_by(|a, b| a.0 == b.0);
    ListenChoices {
        adapters: named,
        tailscale: listen_ip(&ListenOn::Tailscale, &adapters),
    }
}

/// How likely an iPad on the home Wi-Fi is to reach an address, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reach {
    /// Wi-Fi or Ethernet that is up with a default gateway, in 192.168/16,
    /// 10/8 or 172.16/12.
    Lan,
    Other,
    Virtual,
    Vpn,
    /// 169.254/16: the adapter got no answer from DHCP.
    LinkLocal,
}

impl Reach {
    fn label(self) -> &'static str {
        match self {
            Reach::Lan => "lan",
            Reach::Other => "other",
            Reach::Virtual => "virtual",
            Reach::Vpn => "vpn",
            Reach::LinkLocal => "link_local",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ranked {
    pub ip: Ipv4Addr,
    pub reach: Reach,
    pub kind: Kind,
}

const IF_TYPE_ETHERNET: u32 = 6;
const IF_TYPE_PPP: u32 = 23;
const IF_TYPE_LOOPBACK: u32 = 24;
const IF_TYPE_PROP_VIRTUAL: u32 = 53;
const IF_TYPE_WIFI: u32 = 71;
const IF_TYPE_TUNNEL: u32 = 131;

/// VPN drivers that report an Ethernet type, by how their description
/// starts.
const VPN_DRIVERS: &[&str] = &[
    "tailscale",
    "wireguard",
    "cloudflare warp",
    "cloudflare wintun",
    "wintun",
    "zerotier",
    "tap-windows",
    "openvpn",
    "cisco anyconnect",
    "pangp",
    "fortinet",
    "logmein hamachi",
];
/// Virtual switches that report an Ethernet type, by how their description
/// starts. WSL's and Docker's are Hyper-V switches.
const VIRTUAL_DRIVERS: &[&str] = &[
    "hyper-v virtual ethernet adapter",
    "virtualbox host-only",
    "vmware virtual ethernet adapter",
];
/// Hyper-V names its switches' adapters this way: "vEthernet (WSL)".
const HYPER_V_NAME: &str = "vEthernet (";

/// What kind of adapter Windows reports. The interface type decides first;
/// only an Ethernet type is looked at further, by the start of its driver's
/// description and Hyper-V's own naming. A name the user gave, such as
/// "VPN bypass", never makes a network card a VPN.
pub fn classify(if_type: u32, description: &str, name: &str) -> Kind {
    match if_type {
        IF_TYPE_WIFI => return Kind::Wifi,
        IF_TYPE_PPP | IF_TYPE_TUNNEL | IF_TYPE_PROP_VIRTUAL => return Kind::Vpn,
        IF_TYPE_LOOPBACK => return Kind::Virtual,
        IF_TYPE_ETHERNET => {}
        _ => return Kind::Other,
    }
    let description = description.to_lowercase();
    let starts = |drivers: &[&str]| drivers.iter().any(|d| description.starts_with(d));
    if starts(VPN_DRIVERS) {
        Kind::Vpn
    } else if starts(VIRTUAL_DRIVERS) || name.starts_with(HYPER_V_NAME) {
        Kind::Virtual
    } else {
        Kind::Ethernet
    }
}

fn reach(adapter: &Adapter, ip: Ipv4Addr) -> Reach {
    if ip.is_link_local() {
        Reach::LinkLocal
    } else if adapter.kind == Kind::Vpn {
        Reach::Vpn
    } else if adapter.kind == Kind::Virtual {
        Reach::Virtual
    } else if adapter.up
        && adapter.gateway
        && matches!(adapter.kind, Kind::Wifi | Kind::Ethernet)
        && ip.is_private()
    {
        Reach::Lan
    } else {
        Reach::Other
    }
}

/// Every IPv4 address on the PC, best first, in adapter order within a
/// reach. Ranking drops none; loopback is left out because it is never
/// offered to an iPad.
pub fn rank(adapters: &[Adapter]) -> Vec<Ranked> {
    let mut ranked: Vec<Ranked> = adapters
        .iter()
        .flat_map(|adapter| {
            adapter
                .ipv4
                .iter()
                .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
                .map(|&ip| Ranked {
                    ip,
                    reach: reach(adapter, ip),
                    kind: adapter.kind,
                })
        })
        .collect();
    ranked.sort_by_key(|address| address.reach);
    ranked
}

/// Automatic only. Prefer a working card to a tunnel or switch. The
/// route breaks ties between equally good cards. Unix doesn't report
/// gateways here, so keep real cards ahead of unclassified bridges too.
pub(crate) fn automatic(adapters: &[Adapter], route: Option<IpAddr>) -> Option<Ipv4Addr> {
    #[cfg(target_os = "linux")]
    if let Some(ip) = preferred_lan(adapters, route) {
        return Some(ip);
    }
    rank(adapters)
        .into_iter()
        .filter(|a| {
            adapters
                .iter()
                .any(|card| card.up && card.kind == a.kind && card.ipv4.contains(&a.ip))
        })
        .min_by_key(|a| {
            (
                a.reach,
                !matches!(a.kind, Kind::Wifi | Kind::Ethernet),
                Some(IpAddr::V4(a.ip)) != route,
            )
        })
        .map(|a| a.ip)
}

/// The home network address to offer under `shown`: only when `shown` is on
/// a VPN or virtual adapter and another address is on Wi-Fi or Ethernet that
/// is up with a default gateway, in a private range.
pub fn home_hint(adapters: &[Adapter], shown: Ipv4Addr) -> Option<Ipv4Addr> {
    let tunnel = adapters
        .iter()
        .any(|a| matches!(a.kind, Kind::Vpn | Kind::Virtual) && a.ipv4.contains(&shown));
    if !tunnel {
        return None;
    }
    rank(adapters)
        .into_iter()
        .find(|address| address.reach == Reach::Lan && address.ip != shown)
        .map(|address| address.ip)
}

/// How long a listing answers for the same shown address.
const HINT_TTL: Duration = Duration::from_secs(30);

/// The Address row's hint, listed on its own thread at most every 30 s per
/// shown address. Drawing the window and opening the QR code never wait for
/// it, and no lock is held while Windows lists the adapters: the worker
/// takes only this cache's lock, to store what it found.
pub struct HintCache {
    list: fn() -> Option<Vec<Adapter>>,
    ttl: Duration,
    state: Arc<Mutex<HintState>>,
}

#[derive(Default)]
struct HintState {
    /// The shown address last listed for, when, and its hint.
    checked: Option<(Ipv4Addr, Instant, Option<Ipv4Addr>)>,
    listing: bool,
}

impl Default for HintCache {
    fn default() -> Self {
        Self::with(listed, HINT_TTL)
    }
}

impl HintCache {
    fn with(list: fn() -> Option<Vec<Adapter>>, ttl: Duration) -> Self {
        Self {
            list,
            ttl,
            state: Arc::default(),
        }
    }

    /// The hint for `shown` from the last listing. A missing or stale one
    /// starts a listing and reads as before (or none) until it is done.
    pub fn get(&self, shown: Ipv4Addr) -> Option<Ipv4Addr> {
        let (hint, start) = {
            let mut state = self.state.lock();
            let (hint, stale) = match state.checked {
                Some((ip, at, hint)) if ip == shown => (hint, at.elapsed() >= self.ttl),
                _ => (None, true),
            };
            let start = stale && !state.listing;
            state.listing |= start;
            (hint, start)
        };
        if start {
            let (list, listing) = (self.list, Listing(self.state.clone()));
            // A thread that can't start drops the closure, and with it the guard.
            let _ = std::thread::Builder::new()
                .name("address-hint".into())
                .spawn(move || {
                    let hint = list().and_then(|adapters| home_hint(&adapters, shown));
                    listing.0.lock().checked = Some((shown, Instant::now(), hint));
                });
        }
        hint
    }
}

/// Ends a listing when dropped, so a worker that panics loses only that
/// refresh and the next ask lists again.
struct Listing(Arc<Mutex<HintState>>);

impl Drop for Listing {
    fn drop(&mut self) {
        self.0.lock().listing = false;
    }
}

/// The home network addresses among `adapters`: IPv4 on Wi-Fi and Ethernet
/// adapters that are up, in a private range or link-local. Those on an
/// adapter with a default gateway come first and link-local ones last, so a
/// cap on how many are signed keeps the home network's.
/// An iPad checking that it found this PC at an address gets these signed.
pub fn home_addresses_of(adapters: &[Adapter]) -> Vec<Ipv4Addr> {
    let mut addresses: Vec<(Ipv4Addr, bool)> = adapters
        .iter()
        .filter(|adapter| adapter.up && matches!(adapter.kind, Kind::Wifi | Kind::Ethernet))
        .flat_map(|adapter| adapter.ipv4.iter().map(|&ip| (ip, adapter.gateway)))
        .filter(|(ip, _)| ip.is_private() || ip.is_link_local())
        .collect();
    addresses.sort_by_key(|&(ip, gateway)| (ip.is_link_local(), !gateway));
    let mut seen = Vec::with_capacity(addresses.len());
    for (ip, _) in addresses {
        if !seen.contains(&ip) {
            seen.push(ip);
        }
    }
    seen
}

/// How long one listing of the home network addresses answers.
const HOME_TTL: Duration = Duration::from_secs(2);

/// The home network addresses from the last listing, listed on a thread of
/// its own at most every 2 s. Asking never waits: an identity check asks
/// under the session lock, and no listing runs while it is held. Addresses
/// older than that are never given out: the PC may have lost them.
pub struct HomeCache {
    list: fn() -> Option<Vec<Adapter>>,
    ttl: Duration,
    state: Arc<Mutex<HomeState>>,
}

#[derive(Default)]
struct HomeState {
    listed: Option<(Instant, Vec<Ipv4Addr>)>,
    listing: bool,
    /// Bumped each time debug builds clear the cache: a listing begun
    /// before that is dropped.
    cleared: u64,
}

impl HomeCache {
    pub(crate) fn with(list: fn() -> Option<Vec<Adapter>>, ttl: Duration) -> Self {
        Self {
            list,
            ttl,
            state: Arc::default(),
        }
    }

    /// The last listing's addresses while it is fresh: it started less than
    /// `ttl` ago. A missing or expired one reads as none, so nothing is
    /// signed, and starts a listing on its own thread. A listing that is
    /// already expired when it ends is dropped.
    pub fn get(&self) -> Vec<Ipv4Addr> {
        let (addresses, start) = {
            let mut state = self.state.lock();
            let addresses = self.fresh(&state);
            let start = addresses.is_none() && !state.listing;
            state.listing |= start;
            (
                addresses.unwrap_or_default(),
                start.then_some(state.cleared),
            )
        };
        if let Some(cleared) = start {
            let (list, ttl, listing) = (self.list, self.ttl, HomeListing(self.state.clone()));
            // A thread that can't start drops the closure, and with it the guard.
            let _ = std::thread::Builder::new()
                .name("home-addresses".into())
                .spawn(move || {
                    let started = Instant::now();
                    let addresses = list()
                        .map(|adapters| home_addresses_of(&adapters))
                        .unwrap_or_default();
                    let mut state = listing.0.lock();
                    if started.elapsed() < ttl && state.cleared == cleared {
                        state.listed = Some((started, addresses));
                    }
                });
        }
        addresses
    }

    /// The last listing's addresses while it is fresh.
    fn fresh(&self, state: &HomeState) -> Option<Vec<Ipv4Addr>> {
        state
            .listed
            .as_ref()
            .filter(|(started, _)| started.elapsed() < self.ttl)
            .map(|(_, addresses)| addresses.clone())
    }

    /// Debug builds only: the last listing's addresses while it is fresh,
    /// without starting a listing.
    #[cfg(debug_assertions)]
    fn peek(&self) -> Option<Vec<Ipv4Addr>> {
        self.fresh(&self.state.lock())
    }

    /// Debug builds only: forgets the last listing, and any listing under
    /// way, so the next one reads the adapters as they are now.
    #[cfg(debug_assertions)]
    fn clear(&self) {
        let mut state = self.state.lock();
        state.listed = None;
        state.cleared += 1;
    }
}

/// Ends a listing when dropped, so a worker that panics loses only that
/// refresh.
struct HomeListing(Arc<Mutex<HomeState>>);

impl Drop for HomeListing {
    fn drop(&mut self) {
        self.0.lock().listing = false;
    }
}

pub(crate) fn listed_home() -> Option<Vec<Adapter>> {
    listed().or_else(interfaces)
}

/// This PC's home network addresses (see [`home_addresses_of`] and
/// [`HomeCache`]).
pub fn home_addresses() -> Vec<Ipv4Addr> {
    HOME.get()
}

/// While a background refresh runs, leave the QR code steady. This grace
/// period is for display only, never for signed identity replies.
pub(crate) fn qr_addresses() -> Vec<Ipv4Addr> {
    let fresh = HOME.get();
    if !fresh.is_empty() {
        return fresh;
    }
    HOME.state
        .lock()
        .listed
        .as_ref()
        .filter(|(when, _)| when.elapsed() < HOME_TTL * 2)
        .map(|(_, addresses)| addresses.clone())
        .unwrap_or_default()
}

/// [`home_addresses`], listed now: for a thread that may wait for it.
#[cfg(target_os = "macos")]
pub(crate) fn home_addresses_now() -> Vec<Ipv4Addr> {
    listed_home()
        .map(|adapters| home_addresses_of(&adapters))
        .unwrap_or_default()
}

/// Debug builds only: the home network addresses of a fresh listing, if
/// there is one, without starting a listing as [`home_addresses`] does.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn listed_home_addresses() -> Option<Vec<Ipv4Addr>> {
    HOME.peek()
}

static HOME: std::sync::LazyLock<HomeCache> =
    std::sync::LazyLock::new(|| HomeCache::with(listed_home, HOME_TTL));

/// What kind of interface a Unix name and flags say: network cards are
/// named en*, eth* or wl*; point-to-point interfaces are tunnels.
#[cfg(unix)]
fn interface_kind(name: &str, flags: libc::c_int) -> Kind {
    if flags & libc::IFF_LOOPBACK != 0 {
        Kind::Virtual
    } else if flags & libc::IFF_POINTOPOINT != 0 {
        Kind::Vpn
    } else if name.starts_with("wl") {
        Kind::Wifi
    } else if ["en", "eth"].iter().any(|prefix| name.starts_with(prefix)) {
        Kind::Ethernet
    } else {
        Kind::Other
    }
}

/// Unix interfaces with their IPv4 addresses, from `getifaddrs`.
#[cfg(unix)]
fn interfaces() -> Option<Vec<Adapter>> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return None;
    }
    let mut out: Vec<Adapter> = Vec::new();
    let mut next = list;
    while !next.is_null() {
        let entry = unsafe { &*next };
        next = entry.ifa_next;
        if entry.ifa_addr.is_null()
            || i32::from(unsafe { (*entry.ifa_addr).sa_family }) != libc::AF_INET
        {
            continue;
        }
        let sin = unsafe { &*entry.ifa_addr.cast::<libc::sockaddr_in>() };
        let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
        let name = unsafe { std::ffi::CStr::from_ptr(entry.ifa_name) }
            .to_string_lossy()
            .into_owned();
        let flags = entry.ifa_flags as libc::c_int;
        match out.iter_mut().find(|adapter| adapter.name == name) {
            Some(adapter) => adapter.ipv4.push(ip),
            None => out.push(Adapter {
                kind: interface_kind(&name, flags),
                name,
                up: flags & libc::IFF_UP != 0 && flags & libc::IFF_RUNNING != 0,
                gateway: false,
                ipv4: vec![ip],
            }),
        }
    }
    unsafe { libc::freeifaddrs(list) };
    Some(out)
}

#[cfg(not(unix))]
fn interfaces() -> Option<Vec<Adapter>> {
    None
}

/// The local address the OS would use toward a public address.
pub fn default_route() -> Option<IpAddr> {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|socket| {
            socket.connect("8.8.8.8:80")?;
            socket.local_addr()
        })
        .ok()
        .map(|addr| addr.ip())
}

/// The startup line: address counts by reach, the default route's reach, the
/// kinds of adapters with an address and the kinds with a home network
/// address, which tell a PC on a cable from one on Wi-Fi. No address and no
/// adapter name.
pub fn summary(adapters: Option<&[Adapter]>, route: Option<IpAddr>) -> String {
    let Some(adapters) = adapters else {
        return "Network: addresses unavailable".to_string();
    };
    let ranked = rank(adapters);
    let count = |reach: Reach| ranked.iter().filter(|a| a.reach == reach).count();
    let route = match route {
        None => "none",
        Some(ip) => ranked
            .iter()
            .find(|address| IpAddr::V4(address.ip) == ip)
            .map_or("unknown", |address| address.reach.label()),
    };
    let kinds = |reach: Option<Reach>| {
        let mut kinds: Vec<&str> = ranked
            .iter()
            .filter(|address| reach.is_none_or(|reach| address.reach == reach))
            .map(|address| address.kind.label())
            .collect();
        kinds.sort_unstable();
        kinds.dedup();
        kinds.join(" ")
    };
    format!(
        "Network: addresses lan={} other={} virtual={} vpn={} link_local={} route={route} adapters=[{}] lan_adapters=[{}]",
        count(Reach::Lan),
        count(Reach::Other),
        count(Reach::Virtual),
        count(Reach::Vpn),
        count(Reach::LinkLocal),
        kinds(None),
        kinds(Some(Reach::Lan)),
    )
}

pub fn log_addresses() {
    info!("{}", summary(adapters().as_deref(), default_route()));
}

/// Debug builds only: the adapters a GUI test has the hint read.
#[cfg(debug_assertions)]
static TEST_ADAPTERS: Mutex<Option<Vec<Adapter>>> = Mutex::new(None);

/// Held by the tests that set them.
#[cfg(test)]
pub(crate) static TEST_ADAPTERS_IN_USE: Mutex<()> = Mutex::new(());

/// Debug builds only: has the Address row's hint and the home network
/// addresses read `adapters` instead of the PC's, until called with `None`.
/// The last listing of home network addresses is forgotten each time, so no
/// test hears another's.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn set_test_adapters(adapters: Option<Vec<Adapter>>) {
    *TEST_ADAPTERS.lock() = adapters;
    HOME.clear();
}

/// The PC's network adapters. `None` when Windows can't say.
pub(crate) fn listed() -> Option<Vec<Adapter>> {
    #[cfg(debug_assertions)]
    if let Some(adapters) = TEST_ADAPTERS.lock().clone() {
        return Some(adapters);
    }
    adapters()
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn adapters() -> Option<Vec<Adapter>> {
    None
}

#[cfg(target_os = "linux")]
fn linux_routes(routes: &str) -> impl Iterator<Item = &str> {
    routes.lines().filter_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        let name = fields.next()?;
        let destination = fields.next()?;
        let _gateway = fields.next()?;
        let flags = u32::from_str_radix(fields.next()?, 16).ok()?;
        let mask = fields.nth(3)?;
        let usable = flags & u32::from(libc::RTF_UP | libc::RTF_REJECT) == u32::from(libc::RTF_UP);
        (destination == "00000000" && mask == "00000000" && usable).then_some(name)
    })
}

/// Use the same listing for adapter-specific binds, discovery, troubleshooting
/// and the signed home addresses. There need not be a route to the internet.
#[cfg(target_os = "linux")]
pub fn adapters() -> Option<Vec<Adapter>> {
    let mut adapters = interfaces()?;
    let routes = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
    for adapter in &mut adapters {
        let name = adapter.name.as_str();
        let sys = std::path::Path::new("/sys/class/net").join(name);
        adapter.gateway = linux_routes(&routes).any(|dev| dev == name);
        if sys.join("wireless").is_dir() || sys.join("phy80211").exists() {
            adapter.kind = Kind::Wifi;
        } else if adapter.kind == Kind::Other {
            if sys.join("device").exists() || sys.join("bridge").exists() && adapter.gateway {
                adapter.kind = Kind::Ethernet;
            } else if ["docker", "veth", "virbr", "br-"]
                .iter()
                .any(|p| name.starts_with(p))
            {
                adapter.kind = Kind::Virtual;
            }
        }
    }
    Some(adapters)
}

#[cfg(target_os = "linux")]
pub(crate) fn preferred_lan(adapters: &[Adapter], route: Option<IpAddr>) -> Option<Ipv4Addr> {
    let home = home_addresses_of(adapters);
    match route {
        Some(IpAddr::V4(ip)) if home.contains(&ip) && !ip.is_link_local() => Some(ip),
        _ => home.first().copied(),
    }
}

/// Calls `list` with a buffer of `size` bytes, growing it to the size the
/// call asks for at most three times: adapters that keep appearing must not
/// keep the caller listing. u64 elements keep the structures aligned.
/// The first failure in a row is a warning, the rest debug lines: the
/// home page asks every 30 s.
#[cfg(any(windows, test))]
fn fill(
    warned: &AtomicBool,
    mut list: impl FnMut(&mut [u64], &mut u32) -> u32,
) -> Option<Vec<u64>> {
    const ERROR_BUFFER_OVERFLOW: u32 = 111;
    const GROWS: usize = 3;
    let mut size: u32 = 16 * 1024;
    let mut code = None;
    for _ in 0..=GROWS {
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        match list(&mut buffer, &mut size) {
            0 => {
                warned.store(false, Ordering::Relaxed);
                return Some(buffer);
            }
            ERROR_BUFFER_OVERFLOW => {}
            failed => {
                code = Some(failed);
                break;
            }
        }
    }
    let reason = match code {
        Some(code) => format!("error {code}"),
        None => "the list kept growing".to_string(),
    };
    if warned.swap(true, Ordering::Relaxed) {
        tracing::debug!(%reason, "Could not list the network adapters");
    } else {
        tracing::warn!(%reason, "Could not list the network adapters");
    }
    None
}

/// Every adapter with its IPv4 addresses, from the IP Helper API. `None`
/// when Windows can't list them.
#[cfg(windows)]
pub fn adapters() -> Option<Vec<Adapter>> {
    native_adapters(|card, _| card)
}

/// Project extra IP Helper fields while the enumeration buffer is alive.
#[cfg(windows)]
pub(crate) fn native_adapters<T>(
    mut project: impl FnMut(
        Adapter,
        &windows::Win32::NetworkManagement::IpHelper::IP_ADAPTER_ADDRESSES_LH,
    ) -> T,
) -> Option<Vec<T>> {
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
        GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER;
    static WARNED: AtomicBool = AtomicBool::new(false);
    let buffer = fill(&WARNED, |buffer, size| unsafe {
        GetAdaptersAddresses(
            AF_INET.0 as u32,
            flags,
            None,
            Some(buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()),
            size,
        )
    })?;

    let mut out = Vec::new();
    let mut next = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !next.is_null() {
        let adapter = unsafe { &*next };
        let text = |text: windows::core::PWSTR| {
            if text.is_null() {
                String::new()
            } else {
                unsafe { text.to_string() }.unwrap_or_default()
            }
        };
        let mut ipv4 = Vec::new();
        let mut unicast = adapter.FirstUnicastAddress;
        while !unicast.is_null() {
            let address = unsafe { &*unicast };
            let sockaddr = address.Address.lpSockaddr;
            if !sockaddr.is_null() && unsafe { (*sockaddr).sa_family } == AF_INET {
                let sin = unsafe { &*sockaddr.cast::<SOCKADDR_IN>() };
                let raw = unsafe { sin.sin_addr.S_un.S_addr };
                ipv4.push(Ipv4Addr::from(raw.to_ne_bytes()));
            }
            unicast = address.Next;
        }
        out.push(project(
            Adapter {
                name: text(adapter.FriendlyName),
                kind: classify(
                    adapter.IfType,
                    &text(adapter.Description),
                    &text(adapter.FriendlyName),
                ),
                up: adapter.OperStatus == IfOperStatusUp,
                gateway: !adapter.FirstGatewayAddress.is_null(),
                ipv4,
            },
            adapter,
        ));
        next = adapter.Next;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn adapter(kind: Kind, gateway: bool, ip: [u8; 4]) -> Adapter {
        Adapter {
            name: format!("{kind:?}"),
            kind,
            up: true,
            gateway,
            ipv4: vec![Ipv4Addr::from(ip)],
        }
    }

    fn ip(ip: [u8; 4]) -> Ipv4Addr {
        Ipv4Addr::from(ip)
    }

    fn named(name: &str, kind: Kind, ip: [u8; 4]) -> Adapter {
        Adapter {
            name: name.into(),
            ..adapter(kind, kind != Kind::Vpn, ip)
        }
    }

    #[test]
    fn automatic_prefers_a_live_card_then_the_route_among_equals() {
        let wifi = adapter(Kind::Wifi, true, [192, 168, 1, 3]);
        let cable = adapter(Kind::Ethernet, true, [10, 0, 0, 2]);
        for driver in [
            "Cloudflare WARP Interface Tunnel",
            "WireGuard Tunnel",
            "Hyper-V Virtual Ethernet Adapter",
            "VirtualBox Host-Only Ethernet Adapter",
            "Tailscale Tunnel",
        ] {
            let tunnel = adapter(classify(6, driver, ""), true, [100, 80, 1, 2]);
            let route = Some(IpAddr::V4(tunnel.ipv4[0]));
            let mut cards = [tunnel, wifi.clone(), cable.clone()];
            assert_eq!(automatic(&cards, route), Some(wifi.ipv4[0]), "{driver}");
            assert_eq!(
                automatic(&cards, Some(IpAddr::V4(cable.ipv4[0]))),
                Some(cable.ipv4[0])
            );
            cards[1].up = false;
            cards[2].gateway = false;
            assert_eq!(automatic(&cards, route), Some(cable.ipv4[0]));
            cards[2].up = false;
            assert_eq!(automatic(&cards, route), Some(cards[0].ipv4[0]));
            cards[0].up = false;
            assert_eq!(automatic(&cards, route), None);
        }
    }

    #[cfg(windows)]
    #[test]
    fn automatic_address_on_this_pc_is_on_a_live_adapter() {
        let Some(cards) = adapters() else { return };
        let chosen = automatic(&cards, default_route());
        if let Some(ip) = chosen {
            assert!(cards.iter().any(|c| c.up && c.ipv4.contains(&ip)));
        }
        if rank(&cards).iter().any(|a| a.reach == Reach::Lan) {
            assert!(home_addresses_of(&cards).contains(&chosen.unwrap()));
        }
    }

    #[test]
    fn each_listen_choice_finds_its_address_or_none() {
        let mut wifi = named("Wi-Fi", Kind::Wifi, [192, 168, 1, 20]);
        // A routable address beats a link-local one listed first.
        wifi.ipv4.insert(0, ip([169, 254, 3, 4]));
        let mut tailscale = named("Tailscale", Kind::Vpn, [100, 80, 1, 2]);
        // Some ISPs hand out 100.64/10 to a network card. That isn't Tailscale.
        let cgnat = named("Ethernet", Kind::Ethernet, [100, 64, 0, 9]);
        let adapters = [cgnat.clone(), wifi.clone(), tailscale.clone()];

        for list in [&adapters[..], &[]] {
            assert_eq!(listen_ip(&ListenOn::All, list), Some(Ipv4Addr::UNSPECIFIED));
        }
        assert_eq!(
            listen_ip(&ListenOn::Adapter("Wi-Fi".into()), &adapters),
            Some(ip([192, 168, 1, 20]))
        );
        assert_eq!(
            listen_ip(&ListenOn::Tailscale, &adapters),
            Some(ip([100, 80, 1, 2]))
        );
        assert_eq!(listen_ip(&ListenOn::Tailscale, &[cgnat, wifi]), None);
        assert_eq!(
            listen_ip(&ListenOn::Adapter("Ethernet 2".into()), &adapters),
            None
        );
        tailscale.up = false;
        assert_eq!(listen_ip(&ListenOn::Tailscale, &[tailscale]), None);
    }

    /// Test adapters exist in debug builds only.
    #[cfg(debug_assertions)]
    #[test]
    fn a_chosen_network_that_is_not_connected_listens_on_this_pc_only() {
        let _in_use = TEST_ADAPTERS_IN_USE.lock();
        set_test_adapters(Some(vec![
            named("Wi-Fi", Kind::Wifi, [192, 168, 1, 20]),
            named("Loopback", Kind::Virtual, [127, 0, 0, 1]),
        ]));
        assert_eq!(listen_ip_now(&ListenOn::All), Ipv4Addr::UNSPECIFIED);
        assert_eq!(
            listen_ip_now(&ListenOn::Adapter("Wi-Fi".into())),
            ip([192, 168, 1, 20])
        );
        assert_eq!(listen_ip_now(&ListenOn::Tailscale), Ipv4Addr::LOCALHOST);
        let choices = listen_choices();
        assert_eq!(
            choices.adapters,
            vec![("Wi-Fi".to_string(), ip([192, 168, 1, 20]))]
        );
        assert_eq!(choices.tailscale, None);
        assert_eq!(choices.ip(&ListenOn::Tailscale), None);
        assert_eq!(
            choices.ip(&ListenOn::Adapter("Wi-Fi".into())),
            Some(ip([192, 168, 1, 20]))
        );
        set_test_adapters(None);
    }

    #[test]
    fn the_listen_choice_is_saved_as_plain_values() {
        for (choice, json) in [
            (ListenOn::All, r#""all""#),
            (ListenOn::Tailscale, r#""tailscale""#),
            (ListenOn::Adapter("Wi-Fi".into()), r#"{"adapter":"Wi-Fi"}"#),
        ] {
            assert_eq!(serde_json::to_string(&choice).unwrap(), json);
            assert_eq!(serde_json::from_str::<ListenOn>(json).unwrap(), choice);
        }
    }

    #[test]
    fn adapters_are_told_apart_by_type_then_driver() {
        assert_eq!(
            classify(71, "Intel(R) Wi-Fi 6 AX201 160MHz", "Wi-Fi"),
            Kind::Wifi
        );
        assert_eq!(
            classify(6, "Realtek PCIe GbE Family Controller", "Ethernet"),
            Kind::Ethernet
        );
        assert_eq!(
            classify(6, "Hyper-V Virtual Ethernet Adapter", "vEthernet (WSL)"),
            Kind::Virtual
        );
        assert_eq!(
            classify(
                6,
                "Hyper-V Virtual Ethernet Adapter #2",
                "vEthernet (Default Switch)"
            ),
            Kind::Virtual
        );
        // Hyper-V's naming alone, whatever the driver says.
        assert_eq!(
            classify(6, "Microsoft Network Adapter", "vEthernet (DockerNAT)"),
            Kind::Virtual
        );
        assert_eq!(
            classify(6, "VirtualBox Host-Only Ethernet Adapter", "Ethernet 3"),
            Kind::Virtual
        );
        assert_eq!(
            classify(
                6,
                "VMware Virtual Ethernet Adapter for VMnet1",
                "VMware Network Adapter VMnet1"
            ),
            Kind::Virtual
        );
        assert_eq!(classify(53, "Tailscale Tunnel", "Tailscale"), Kind::Vpn);
        assert_eq!(classify(53, "WireGuard Tunnel", "wg0"), Kind::Vpn);
        assert_eq!(
            classify(6, "ZeroTier Virtual Port", "ZeroTier One"),
            Kind::Vpn
        );
        assert_eq!(
            classify(6, "TAP-Windows Adapter V9", "Ethernet 2"),
            Kind::Vpn
        );
        assert_eq!(
            classify(131, "Microsoft Teredo Tunneling Adapter", "Teredo"),
            Kind::Vpn
        );
        assert_eq!(classify(23, "WAN Miniport (PPPOE)", "Broadband"), Kind::Vpn);
        assert_eq!(
            classify(24, "Software Loopback Interface 1", ""),
            Kind::Virtual
        );
    }

    /// Names are the user's: a network card called after a VPN or Docker is
    /// still a network card, and a VPN's name on Wi-Fi is still Wi-Fi.
    #[test]
    fn a_network_card_keeps_its_kind_whatever_it_is_named() {
        for name in [
            "VPN bypass",
            "Docker",
            "Tailscale backup",
            "WSL",
            "vEthernet",
        ] {
            assert_eq!(
                classify(6, "Realtek PCIe GbE Family Controller", name),
                Kind::Ethernet,
                "{name}"
            );
            assert_eq!(
                classify(71, "Intel(R) Wi-Fi 6 AX201 160MHz", name),
                Kind::Wifi,
                "{name}"
            );
        }
        // A driver's description is matched from its start only.
        assert_eq!(
            classify(6, "Intel(R) Ethernet for VPN appliances", "Ethernet"),
            Kind::Ethernet
        );
        let renamed = classify(6, "Realtek PCIe GbE Family Controller", "VPN bypass");
        let adapters = [
            adapter(renamed, true, [192, 168, 1, 5]),
            adapter(Kind::Wifi, true, [192, 168, 1, 20]),
        ];
        assert_eq!(home_hint(&adapters, ip([192, 168, 1, 5])), None);
    }

    /// Tailscale with an exit node owns the default route.
    #[test]
    fn tailscale_gets_the_wifi_address_as_a_hint() {
        let adapters = [
            adapter(Kind::Vpn, false, [100, 80, 1, 2]),
            adapter(Kind::Wifi, true, [192, 168, 1, 20]),
        ];
        let ranked = rank(&adapters);
        assert_eq!(ranked[0].ip, ip([192, 168, 1, 20]));
        assert_eq!(ranked[1].reach, Reach::Vpn);
        assert_eq!(
            home_hint(&adapters, ip([100, 80, 1, 2])),
            Some(ip([192, 168, 1, 20]))
        );
        // Shown on Wi-Fi already: nothing to add.
        assert_eq!(home_hint(&adapters, ip([192, 168, 1, 20])), None);
    }

    /// Some ISPs hand out 100.64/10 addresses. That network card is the
    /// home network, not a VPN.
    #[test]
    fn cgnat_on_a_network_card_is_not_a_vpn() {
        let adapters = [
            adapter(Kind::Ethernet, true, [100, 100, 7, 1]),
            adapter(Kind::Ethernet, true, [10, 0, 0, 9]),
        ];
        assert!(rank(&adapters).iter().all(|a| a.reach != Reach::Vpn));
        assert_eq!(home_hint(&adapters, ip([100, 100, 7, 1])), None);
    }

    #[test]
    fn a_hyper_v_switch_gets_the_ethernet_address_as_a_hint() {
        let adapters = [
            adapter(Kind::Virtual, false, [172, 21, 0, 1]),
            adapter(Kind::Ethernet, true, [192, 168, 0, 14]),
        ];
        assert_eq!(rank(&adapters)[0].kind, Kind::Ethernet);
        assert_eq!(
            home_hint(&adapters, ip([172, 21, 0, 1])),
            Some(ip([192, 168, 0, 14]))
        );
    }

    #[test]
    fn wifi_comes_before_docker_and_wsl() {
        let adapters = [
            adapter(Kind::Virtual, false, [172, 17, 0, 1]),
            adapter(Kind::Virtual, false, [172, 28, 96, 1]),
            adapter(Kind::Wifi, true, [10, 0, 0, 5]),
        ];
        let ranked: Vec<(Ipv4Addr, Reach)> = rank(&adapters)
            .into_iter()
            .map(|address| (address.ip, address.reach))
            .collect();
        assert_eq!(
            ranked,
            [
                (ip([10, 0, 0, 5]), Reach::Lan),
                (ip([172, 17, 0, 1]), Reach::Virtual),
                (ip([172, 28, 96, 1]), Reach::Virtual),
            ]
        );
        assert_eq!(
            home_hint(&adapters, ip([172, 17, 0, 1])),
            Some(ip([10, 0, 0, 5]))
        );
    }

    #[test]
    fn only_a_vpn_gets_no_hint() {
        let adapters = [adapter(Kind::Vpn, true, [10, 8, 0, 2])];
        assert_eq!(rank(&adapters)[0].reach, Reach::Vpn);
        assert_eq!(home_hint(&adapters, ip([10, 8, 0, 2])), None);
    }

    #[test]
    fn link_local_only_gets_no_hint() {
        let adapters = [
            adapter(Kind::Vpn, false, [10, 8, 0, 2]),
            adapter(Kind::Wifi, false, [169, 254, 10, 2]),
        ];
        assert_eq!(rank(&adapters)[1].reach, Reach::LinkLocal);
        assert_eq!(home_hint(&adapters, ip([10, 8, 0, 2])), None);
    }

    /// The address with a default gateway is offered over one without.
    /// Between two home networks there is nothing to add.
    #[test]
    fn of_several_lans_the_one_with_a_gateway_is_offered() {
        let adapters = [
            adapter(Kind::Ethernet, false, [192, 168, 50, 2]),
            adapter(Kind::Wifi, true, [192, 168, 1, 20]),
            adapter(Kind::Vpn, true, [10, 41, 107, 216]),
        ];
        assert_eq!(rank(&adapters)[0].ip, ip([192, 168, 1, 20]));
        assert_eq!(
            home_hint(&adapters, ip([10, 41, 107, 216])),
            Some(ip([192, 168, 1, 20]))
        );

        let two = [
            adapter(Kind::Wifi, true, [192, 168, 1, 20]),
            adapter(Kind::Ethernet, true, [10, 0, 0, 7]),
        ];
        assert_eq!(home_hint(&two, ip([10, 0, 0, 7])), None);
    }

    #[test]
    fn a_down_adapter_is_not_the_home_network() {
        let mut down = adapter(Kind::Ethernet, true, [192, 168, 1, 5]);
        down.up = false;
        assert_eq!(rank(&[down.clone()])[0].reach, Reach::Other);
        let adapters = [adapter(Kind::Vpn, true, [10, 8, 0, 2]), down];
        assert_eq!(home_hint(&adapters, ip([10, 8, 0, 2])), None);
    }

    /// An address on no listed adapter (the list changed since) gets none.
    #[test]
    fn an_unlisted_address_gets_no_hint() {
        let adapters = [adapter(Kind::Wifi, true, [192, 168, 1, 20])];
        assert_eq!(home_hint(&adapters, ip([100, 80, 1, 2])), None);
    }

    /// Ranking only orders the PC's addresses; mDNS advertises every one of
    /// them regardless (see `discovery`).
    #[test]
    fn ranking_keeps_every_address() {
        let adapters = [
            adapter(Kind::Vpn, false, [100, 80, 1, 2]),
            Adapter {
                name: "Wi-Fi".into(),
                kind: Kind::Wifi,
                up: true,
                gateway: true,
                ipv4: vec![ip([192, 168, 1, 20]), ip([169, 254, 3, 4])],
            },
            adapter(Kind::Virtual, false, [127, 0, 0, 1]),
        ];
        let mut ranked: Vec<Ipv4Addr> = rank(&adapters).iter().map(|a| a.ip).collect();
        ranked.sort();
        assert_eq!(
            ranked,
            [
                ip([100, 80, 1, 2]),
                ip([169, 254, 3, 4]),
                ip([192, 168, 1, 20])
            ]
        );
    }

    #[test]
    fn the_summary_names_no_address_or_adapter() {
        let wifi = classify(71, "Intel(R) Wi-Fi 6 AX201", "Wi-Fi (Jane's DESKTOP-JANE)");
        let tailscale = classify(53, "Tailscale Tunnel", "Tailscale");
        let switch = classify(6, "Hyper-V Virtual Ethernet Adapter", "vEthernet (WSL)");
        let adapters = [
            adapter(tailscale, false, [100, 80, 1, 2]),
            adapter(wifi, true, [192, 168, 1, 20]),
            adapter(switch, false, [172, 21, 0, 1]),
        ];
        let line = summary(Some(&adapters), Some(IpAddr::V4(ip([100, 80, 1, 2]))));
        assert_eq!(
            line,
            "Network: addresses lan=1 other=0 virtual=1 vpn=1 link_local=0 route=vpn \
             adapters=[virtual vpn wifi] lan_adapters=[wifi]"
        );
        // A PC on a cable, its Wi-Fi without DHCP: which one iPads reach.
        let cable = classify(6, "Realtek PCIe GbE Family Controller", "Ethernet");
        let both = [
            adapter(cable, true, [192, 168, 1, 21]),
            adapter(wifi, false, [169, 254, 7, 9]),
        ];
        assert_eq!(
            summary(Some(&both), Some(IpAddr::V4(ip([192, 168, 1, 21])))),
            "Network: addresses lan=1 other=0 virtual=0 vpn=0 link_local=1 route=lan \
             adapters=[ethernet wifi] lan_adapters=[ethernet]"
        );
        for private in [
            "100.",
            "192.",
            "172.",
            ".1",
            "Jane",
            "DESKTOP",
            "Intel",
            "Tailscale",
            "WSL",
        ] {
            assert!(!line.contains(private), "{private} in {line}");
        }
        assert_eq!(summary(None, None), "Network: addresses unavailable");
        assert!(summary(Some(&[]), None).contains("route=none adapters=[] lan_adapters=[]"));
    }

    /// Windows says the list grew every time: three bigger buffers, then no
    /// list, so no hint.
    /// What an identity proof signs: home network addresses on network
    /// cards that are up, never a VPN's or a virtual switch's, even in a
    /// private range.
    #[test]
    fn home_addresses_are_on_network_cards_that_are_up() {
        let mut down = adapter(Kind::Ethernet, true, [192, 168, 7, 2]);
        down.up = false;
        let adapters = [
            adapter(Kind::Vpn, false, [10, 8, 0, 2]),
            adapter(Kind::Virtual, false, [172, 20, 0, 1]),
            adapter(Kind::Wifi, true, [169, 254, 3, 4]),
            down,
            adapter(Kind::Other, true, [192, 168, 9, 9]),
            Adapter {
                ipv4: vec![
                    ip([192, 168, 1, 20]),
                    ip([203, 0, 113, 5]),
                    ip([192, 168, 1, 20]),
                ],
                ..adapter(Kind::Ethernet, true, [0, 0, 0, 0])
            },
            adapter(Kind::Wifi, true, [10, 0, 0, 31]),
        ];
        assert_eq!(
            home_addresses_of(&adapters),
            [
                ip([192, 168, 1, 20]),
                ip([10, 0, 0, 31]),
                ip([169, 254, 3, 4])
            ]
        );
        assert!(home_addresses_of(&[]).is_empty());
    }

    /// The home network's address goes first, so the 4 signed include it
    /// however many other addresses the PC has.
    #[test]
    fn home_addresses_with_a_gateway_come_first() {
        let direct = Adapter {
            ipv4: (1..=4).map(|last| ip([10, 0, 9, last])).collect(),
            ..adapter(Kind::Ethernet, false, [0, 0, 0, 0])
        };
        let adapters = [
            adapter(Kind::Wifi, true, [169, 254, 3, 4]),
            direct,
            adapter(Kind::Wifi, true, [192, 168, 1, 20]),
        ];
        let addresses = home_addresses_of(&adapters);
        assert_eq!(addresses[0], ip([192, 168, 1, 20]));
        assert_eq!(
            addresses[1..5],
            (1..=4).map(|last| ip([10, 0, 9, last])).collect::<Vec<_>>()[..]
        );
        assert_eq!(addresses.last(), Some(&ip([169, 254, 3, 4])));
    }

    static SLOW_CALLS: AtomicUsize = AtomicUsize::new(0);

    fn slow_home() -> Option<Vec<Adapter>> {
        SLOW_CALLS.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(150));
        tailscale_and_wifi()
    }

    /// A listing that took longer than its lifetime is already stale when
    /// it arrives: it is dropped, and the addresses stay unknown.
    #[test]
    fn a_listing_older_than_its_lifetime_is_dropped() {
        let cache = HomeCache::with(slow_home, Duration::from_millis(50));
        let deadline = Instant::now() + Duration::from_secs(10);
        while SLOW_CALLS.load(Ordering::SeqCst) < 3 {
            assert!(cache.get().is_empty(), "a stale listing was signed");
            assert!(Instant::now() < deadline, "no listing finished");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    static HOME_GATE: Mutex<()> = Mutex::new(());
    static HOME_CALLS: AtomicUsize = AtomicUsize::new(0);
    static HOME_THREAD: Mutex<Option<String>> = Mutex::new(None);

    fn gated_home() -> Option<Vec<Adapter>> {
        *HOME_THREAD.lock() = std::thread::current().name().map(str::to_string);
        HOME_CALLS.fetch_add(1, Ordering::SeqCst);
        let _open = HOME_GATE.lock();
        tailscale_and_wifi()
    }

    /// An identity check asks under the session lock: while the adapters are
    /// still being listed it gets none at once, from one listing on a thread
    /// of its own, and the addresses once it is done.
    #[test]
    fn home_addresses_never_wait_for_the_listing() {
        let cache = Arc::new(HomeCache::with(gated_home, HOME_TTL));
        let closed = HOME_GATE.lock();
        for _ in 0..50 {
            let (answer, asked) = std::sync::mpsc::channel();
            let asking = cache.clone();
            std::thread::spawn(move || answer.send(asking.get()));
            let addresses = asked
                .recv_timeout(Duration::from_secs(1))
                .expect("asking waited for the listing");
            assert!(addresses.is_empty());
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while HOME_CALLS.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "no listing started");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(HOME_THREAD.lock().as_deref(), Some("home-addresses"));
        drop(closed);
        let deadline = Instant::now() + Duration::from_secs(10);
        while cache.get().is_empty() {
            assert!(Instant::now() < deadline, "the addresses never came");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(cache.get(), [ip([192, 168, 1, 20])]);
        assert_eq!(HOME_CALLS.load(Ordering::SeqCst), 1);
    }

    static SWITCHED_GATE: Mutex<()> = Mutex::new(());
    static SWITCHED_CALLS: AtomicUsize = AtomicUsize::new(0);
    static SWITCHED_IP: Mutex<[u8; 4]> = Mutex::new([192, 168, 1, 20]);

    fn switched_home() -> Option<Vec<Adapter>> {
        let listed = *SWITCHED_IP.lock();
        SWITCHED_CALLS.fetch_add(1, Ordering::SeqCst);
        let _open = SWITCHED_GATE.lock();
        Some(vec![adapter(Kind::Wifi, true, listed)])
    }

    /// Clearing forgets a fresh listing at once, and drops one that was
    /// under way when the adapters changed: a test never hears the
    /// addresses of the adapters it replaced.
    #[cfg(debug_assertions)]
    #[test]
    fn a_cleared_cache_never_gives_the_old_addresses() {
        let cache = HomeCache::with(switched_home, HOME_TTL);
        let deadline = Instant::now() + Duration::from_secs(10);
        while cache.get() != [ip([192, 168, 1, 20])] {
            assert!(Instant::now() < deadline, "never listed");
            std::thread::sleep(Duration::from_millis(5));
        }
        // The get after clearing starts a listing of the old adapters; the
        // adapters change and the cache is cleared again while it runs.
        let closed = SWITCHED_GATE.lock();
        cache.clear();
        assert!(cache.get().is_empty(), "a cleared listing was given out");
        // The first listing may have published before its worker let go:
        // asking again starts the second once it has.
        let deadline = Instant::now() + Duration::from_secs(10);
        while SWITCHED_CALLS.load(Ordering::SeqCst) < 2 {
            assert!(cache.get().is_empty(), "a cleared listing was given out");
            assert!(Instant::now() < deadline, "no listing started");
            std::thread::sleep(Duration::from_millis(5));
        }
        *SWITCHED_IP.lock() = [192, 168, 1, 30];
        cache.clear();
        drop(closed);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let addresses = cache.get();
            assert_ne!(
                addresses,
                [ip([192, 168, 1, 20])],
                "the old listing came back"
            );
            if addresses == [ip([192, 168, 1, 30])] {
                break;
            }
            assert!(Instant::now() < deadline, "the new addresses never came");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_usable_default_routes_count_toward_a_lan_choice() {
        let routes = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT
wlan0 00000000 0101A8C0 0003 0 0 600 00000000 0 0 0
eth0 00000000 00000000 0201 0 0 0 00000000 0 0 0
down0 00000000 00000000 0002 0 0 0 00000000 0 0 0
vpn0 00000000 00000000 0001 0 0 0 00000080 0 0 0
lan0 0001A8C0 00000000 0001 0 0 0 00FFFFFF 0 0 0
enp1s0 00000000 00000000 0001 0 0 23 00000000 0 0 0
incomplete 00000000 0101A8C0 0003";
        assert_eq!(
            linux_routes(routes).collect::<Vec<_>>(),
            ["wlan0", "enp1s0"]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_tunnel_default_does_not_replace_the_address_an_ipad_can_use() {
        let lan = ip([192, 168, 1, 20]);
        let wired = ip([10, 4, 2, 1]);
        let adapters = [
            adapter(Kind::Virtual, true, [172, 17, 0, 1]),
            adapter(Kind::Vpn, true, [10, 9, 0, 4]),
            adapter(Kind::Ethernet, false, wired.octets()),
            adapter(Kind::Wifi, true, lan.octets()),
        ];
        for route in [
            None,
            Some(ip([10, 9, 0, 4]).into()),
            Some(ip([172, 17, 0, 1]).into()),
        ] {
            assert_eq!(preferred_lan(&adapters, route), Some(lan));
        }
        assert_eq!(preferred_lan(&adapters, Some(wired.into())), Some(wired));
        assert_eq!(preferred_lan(&adapters[..2], None), None);
        assert_eq!(preferred_lan(&adapters[2..3], None), Some(wired));
    }

    #[cfg(unix)]
    #[test]
    fn unix_interfaces_are_told_apart_by_flags_then_name() {
        assert_eq!(interface_kind("en0", libc::IFF_UP), Kind::Ethernet);
        assert_eq!(interface_kind("wlan0", libc::IFF_UP), Kind::Wifi);
        assert_eq!(interface_kind("utun3", libc::IFF_POINTOPOINT), Kind::Vpn);
        assert_eq!(interface_kind("en5", libc::IFF_POINTOPOINT), Kind::Vpn);
        assert_eq!(interface_kind("lo0", libc::IFF_LOOPBACK), Kind::Virtual);
        assert_eq!(interface_kind("bridge100", libc::IFF_UP), Kind::Other);
        assert_eq!(interface_kind("docker0", libc::IFF_UP), Kind::Other);
    }

    #[test]
    fn listing_gives_up_after_three_bigger_buffers() {
        let warned = AtomicBool::new(false);
        let mut calls = 0;
        let listed = fill(&warned, |buffer, size| {
            calls += 1;
            assert!(buffer.len() * 8 >= *size as usize);
            *size += 4096;
            111
        });
        assert_eq!(listed, None);
        assert_eq!(calls, 4);

        let mut calls = 0;
        let listed = fill(&warned, |_, size| {
            calls += 1;
            if calls < 4 {
                *size = 64 * 1024;
                111
            } else {
                0
            }
        });
        assert_eq!(listed.map(|buffer| buffer.len()), Some(64 * 1024 / 8));
        assert_eq!(fill(&warned, |_, _| 232), None);
    }

    #[derive(Clone, Default)]
    struct Levels(Arc<Mutex<Vec<tracing::Level>>>);

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Levels {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            self.0.lock().push(*event.metadata().level());
        }
    }

    /// Windows keeps failing while the home page asks every 30 s: one
    /// warning, then debug lines, until a listing works again.
    #[test]
    fn repeated_failures_warn_once() {
        use tracing::Level;
        use tracing_subscriber::prelude::*;
        let warned = AtomicBool::new(false);
        let levels = Levels::default();
        let subscriber = tracing_subscriber::registry().with(levels.clone());
        crate::logging::prepare_log_capture();
        tracing::subscriber::with_default(subscriber, || {
            for _ in 0..3 {
                assert_eq!(fill(&warned, |_, _| 232), None);
            }
            let growing = fill(&warned, |_, size| {
                *size += 4096;
                111
            });
            assert_eq!(growing, None);
            assert!(fill(&warned, |_, _| 0).is_some());
            assert_eq!(fill(&warned, |_, _| 232), None);
        });
        assert_eq!(
            *levels.0.lock(),
            [
                Level::WARN,
                Level::DEBUG,
                Level::DEBUG,
                Level::DEBUG,
                Level::WARN
            ]
        );
    }

    fn wait_for(cache: &HintCache, shown: Ipv4Addr) -> Option<Ipv4Addr> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(hint) = cache.get(shown) {
                return Some(hint);
            }
            assert!(Instant::now() < deadline, "the hint never came");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn tailscale_and_wifi() -> Option<Vec<Adapter>> {
        Some(vec![
            adapter(Kind::Vpn, false, [100, 80, 1, 2]),
            adapter(Kind::Wifi, true, [192, 168, 1, 20]),
        ])
    }

    static GATE: Mutex<()> = Mutex::new(());
    static GATED_CALLS: AtomicUsize = AtomicUsize::new(0);
    static GATED_THREAD: Mutex<Option<String>> = Mutex::new(None);

    fn gated() -> Option<Vec<Adapter>> {
        *GATED_THREAD.lock() = std::thread::current().name().map(str::to_string);
        GATED_CALLS.fetch_add(1, Ordering::SeqCst);
        let _open = GATE.lock();
        tailscale_and_wifi()
    }

    /// The window asks every frame. While Windows is still listing, it gets
    /// no hint at once, from the same single listing, on a thread of its
    /// own: no lock the window holds (`PIPELINE_STATS` included) is held
    /// while listing.
    #[test]
    fn the_window_never_waits_for_the_listing() {
        let cache = HintCache::with(gated, HINT_TTL);
        let shown = ip([100, 80, 1, 2]);
        let closed = GATE.lock();
        for _ in 0..50 {
            let asked = Instant::now();
            assert_eq!(cache.get(shown), None);
            assert!(asked.elapsed() < Duration::from_secs(1));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while GATED_CALLS.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "no listing started");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(GATED_THREAD.lock().as_deref(), Some("address-hint"));
        drop(closed);
        assert_eq!(wait_for(&cache, shown), Some(ip([192, 168, 1, 20])));
        assert_eq!(GATED_CALLS.load(Ordering::SeqCst), 1);
    }

    static COUNTED_CALLS: AtomicUsize = AtomicUsize::new(0);

    fn counted() -> Option<Vec<Adapter>> {
        COUNTED_CALLS.fetch_add(1, Ordering::SeqCst);
        tailscale_and_wifi()
    }

    /// One listing answers for 30 s; another shown address is listed anew.
    #[test]
    fn a_listing_answers_until_it_is_stale() {
        let cache = HintCache::with(counted, HINT_TTL);
        let tailscale = ip([100, 80, 1, 2]);
        assert_eq!(wait_for(&cache, tailscale), Some(ip([192, 168, 1, 20])));
        for _ in 0..100 {
            assert_eq!(cache.get(tailscale), Some(ip([192, 168, 1, 20])));
        }
        assert_eq!(COUNTED_CALLS.load(Ordering::SeqCst), 1);

        // Wi-Fi shown: listed again, and nothing to add.
        let wifi = ip([192, 168, 1, 20]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while COUNTED_CALLS.load(Ordering::SeqCst) < 2 || cache.state.lock().listing {
            assert_eq!(cache.get(wifi), None);
            assert!(Instant::now() < deadline, "no second listing");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(cache.get(wifi), None);
        assert_eq!(COUNTED_CALLS.load(Ordering::SeqCst), 2);
    }

    static PANICKY_CALLS: AtomicUsize = AtomicUsize::new(0);

    fn panics_once() -> Option<Vec<Adapter>> {
        if PANICKY_CALLS.fetch_add(1, Ordering::SeqCst) == 0 {
            panic!("listing failed");
        }
        tailscale_and_wifi()
    }

    /// A listing that panics loses only that refresh: the next ask lists
    /// again and gets the hint.
    #[test]
    fn a_panicking_listing_does_not_block_the_next() {
        let cache = HintCache::with(panics_once, HINT_TTL);
        let shown = ip([100, 80, 1, 2]);
        assert_eq!(wait_for(&cache, shown), Some(ip([192, 168, 1, 20])));
        assert_eq!(PANICKY_CALLS.load(Ordering::SeqCst), 2);
    }

    fn unlisted() -> Option<Vec<Adapter>> {
        None
    }

    /// No list (Windows failed, or not Windows): no hint, ever.
    #[test]
    fn without_a_list_there_is_no_hint() {
        let cache = HintCache::with(unlisted, Duration::ZERO);
        let shown = ip([100, 80, 1, 2]);
        let deadline = Instant::now() + Duration::from_millis(200);
        while Instant::now() < deadline {
            assert_eq!(cache.get(shown), None);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
