//! Whether Windows Firewall lets iPads reach this copy of the host.
//!
//! An iPad whose HELLO never arrives says "Your PC didn't answer" while the
//! PC says it is ready, and neither side could tell why. The usual blocks are
//! on the PC: an inbound Block rule for this exe, which Windows adds when its
//! "allow access" prompt is dismissed and which beats every Allow rule, or
//! "Blocks all incoming connections" on the network's profile. A background
//! thread reads the firewall policy at startup and every [`RECHECK`] and logs
//! the result when it changes.
//!
//! Automatic can change the code's first address. A manual choice wins.
//!
//! | Evidence on the displayed network | Window | Pairing code |
//! | --- | --- | --- |
//! | Allowed or fresh decoded video | Ready | Keep the address |
//! | New frames assembled, decode unknown | No repair | Keep the address |
//! | Missing permission, including a possible profile mismatch | May be blocked | Keep home first |
//! | Only a narrower rule | May be blocked, open Windows Security | Keep home first |
//! | Definite block, another address could work | Warn about the affected address | Prefer an allowed address, then an unconfirmed one |
//! | This program or all incoming traffic blocked on every route | Can't reach this PC | Hide until the block clears |
//! | Network changed or read failed | No stale advice | Keep the address |
//!
//! The log line names profiles and counts rules. It holds no path, rule name
//! or address.

#[cfg(any(windows, test))]
use eternal_wire::v2::control::ReceiverReport;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
#[cfg(any(windows, test))]
use std::time::Instant;

#[cfg(any(windows, test))]
use tracing::{info, warn};

/// How often the policy is read again: a network can turn Public, and a rule
/// can be added, while the app runs.
pub const RECHECK: Duration = Duration::from_secs(60);

/// The Windows Firewall profiles, as `NET_FW_PROFILE_TYPE2` bits.
pub const DOMAIN: u32 = 1;
pub const PRIVATE: u32 = 2;
pub const PUBLIC: u32 = 4;

/// One profile in use on a connected network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Profile {
    pub bit: u32,
    pub on: bool,
    /// "Blocks all incoming connections, including those in the list of
    /// allowed apps".
    pub block_all_inbound: bool,
}

/// An inbound rule, as far as the verdict needs it. Text fields hold what
/// Windows stores (`*` or empty means any); `None` is a field that could not
/// be read, which the verdict treats as unknown, never as any.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Rule {
    /// The program path as stored, which may use `%ProgramFiles%` and the
    /// like. Empty: the rule is for every program.
    pub program: Option<String>,
    pub allow: bool,
    pub enabled: bool,
    /// UDP or any protocol.
    pub udp: bool,
    pub profiles: u32,
    pub local_ports: Option<String>,
    pub remote_ports: Option<String>,
    pub local_addresses: Option<String>,
    pub remote_addresses: Option<String>,
    /// `All`, or some of `Wireless`, `Lan`, `RemoteAccess`.
    pub interface_types: Option<String>,
    /// The rule names particular interfaces.
    pub interfaces: Option<bool>,
    /// The rule is for a service, not every process of the program.
    pub service: Option<String>,
    /// INetFwRule3's restrictions: an app package, a user owning the
    /// process, and users or machines allowed to connect. Any of them limits
    /// whose traffic the rule is for.
    pub package: Option<String>,
    pub local_user_owner: Option<String>,
    pub local_users: Option<String>,
    pub remote_users: Option<String>,
    pub remote_machines: Option<String>,
    /// `NET_FW_AUTHENTICATE_TYPE`: 0 is none; anything else asks for IPsec.
    pub secure_flags: Option<i32>,
}

impl Rule {
    /// An inbound rule for `program` (empty: every program) with no scope
    /// beyond its protocol.
    pub fn unscoped(program: &str, allow: bool, profiles: u32) -> Self {
        Self {
            program: Some(program.into()),
            allow,
            enabled: true,
            udp: true,
            profiles,
            local_ports: Some("*".into()),
            remote_ports: Some("*".into()),
            local_addresses: Some("*".into()),
            remote_addresses: Some("*".into()),
            interface_types: Some("All".into()),
            interfaces: Some(false),
            service: Some(String::new()),
            package: Some(String::new()),
            local_user_owner: Some(String::new()),
            local_users: Some(String::new()),
            remote_users: Some(String::new()),
            remote_machines: Some(String::new()),
            secure_flags: Some(0),
        }
    }
}

/// The text fields of a firewall rule, read one by one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Program,
    LocalPorts,
    RemotePorts,
    LocalAddresses,
    RemoteAddresses,
    InterfaceTypes,
    Service,
    /// INetFwRule3 from here on.
    Package,
    LocalUserOwner,
    LocalUsers,
    RemoteUsers,
    RemoteMachines,
}

/// A rule as Windows hands it out. Each getter can fail on its own.
pub trait RuleSource {
    fn inbound(&self) -> Result<bool, String>;
    fn allow(&self) -> Result<bool, String>;
    fn enabled(&self) -> Result<bool, String>;
    /// `NET_FW_IP_PROTOCOL`: 17 is UDP, 256 any.
    fn protocol(&self) -> Result<i32, String>;
    fn profiles(&self) -> Result<i32, String>;
    fn text(&self, field: Field) -> Result<String, String>;
    /// Whether the rule names particular interfaces.
    fn interfaces_listed(&self) -> Result<bool, String>;
    /// INetFwRule3's `SecureFlags`.
    fn secure_flags(&self) -> Result<i32, String>;
}

/// The inbound rule `source` describes, or `None` for an outbound one. A
/// failed direction, action, state, protocol or profile read fails the
/// whole reading; a text field that can't be read stays unknown.
pub fn rule_from(source: &impl RuleSource) -> Result<Option<Rule>, String> {
    if !source.inbound()? {
        return Ok(None);
    }
    let text = |field| source.text(field).ok();
    let protocol = source.protocol()?;
    Ok(Some(Rule {
        program: text(Field::Program),
        allow: source.allow()?,
        enabled: source.enabled()?,
        udp: protocol == 17 || protocol == 256,
        profiles: source.profiles()? as u32,
        local_ports: text(Field::LocalPorts),
        remote_ports: text(Field::RemotePorts),
        local_addresses: text(Field::LocalAddresses),
        remote_addresses: text(Field::RemoteAddresses),
        interface_types: text(Field::InterfaceTypes),
        interfaces: source.interfaces_listed().ok(),
        service: text(Field::Service),
        package: text(Field::Package),
        local_user_owner: text(Field::LocalUserOwner),
        local_users: text(Field::LocalUsers),
        remote_users: text(Field::RemoteUsers),
        remote_machines: text(Field::RemoteMachines),
        secure_flags: source.secure_flags().ok(),
    }))
}

/// How far a rule reaches the stream's traffic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Every datagram an iPad sends to the stream port.
    All,
    /// Only some, or unknown: it names addresses, ports, interfaces, a
    /// service, a package, users or machines, asks for IPsec, or a field of
    /// it could not be read.
    Some,
    /// None of it: another port.
    None,
}

/// Whether `ports` (`*`, or numbers and ranges such as `80,9000-9999`)
/// covers `port`. Keywords such as `RPC` cover no stream port.
pub fn covers(ports: &str, port: u16) -> bool {
    let ports = ports.trim();
    if ports.is_empty() || ports == "*" {
        return true;
    }
    ports.split(',').map(str::trim).any(|part| {
        let (low, high) = part.split_once('-').unwrap_or((part, part));
        match (low.trim().parse::<u16>(), high.trim().parse::<u16>()) {
            (Ok(low), Ok(high)) => (low..=high).contains(&port),
            _ => false,
        }
    })
}

/// Read, and any: an unknown field is not.
fn any(value: &Option<String>) -> bool {
    value
        .as_deref()
        .map(str::trim)
        .is_some_and(|value| value.is_empty() || value == "*")
}

/// How far `rule` reaches datagrams to `port`.
pub fn reach(rule: &Rule, port: u16) -> Reach {
    if rule
        .local_ports
        .as_deref()
        .is_some_and(|ports| !covers(ports, port))
    {
        return Reach::None;
    }
    if applies_on(rule, None) && rule.secure_flags == Some(0) {
        Reach::All
    } else {
        Reach::Some
    }
}

/// Once protocol and port match, check the addresses and interface.
/// The separate IPsec override check still applies across interfaces.
fn applies_on(rule: &Rule, interface: Option<&str>) -> bool {
    let all_types = rule
        .interface_types
        .as_deref()
        .map(str::trim)
        .is_some_and(|types| {
            types.is_empty()
                || types.eq_ignore_ascii_case("all")
                || interface.is_some_and(|kind| {
                    types
                        .split(',')
                        .any(|t| t.trim().eq_ignore_ascii_case(kind))
                })
        });
    // Ports that cover the stream's are no limit; ports never read are.
    rule.local_ports.is_some()
        && any(&rule.remote_ports)
        && any(&rule.local_addresses)
        && any(&rule.remote_addresses)
        && all_types
        && rule.interfaces == Some(false)
        && [
            &rule.service,
            &rule.package,
            &rule.local_user_owner,
            &rule.local_users,
            &rule.remote_users,
            &rule.remote_machines,
        ]
        .iter()
        .all(|value| value.as_deref().is_some_and(|v| v.trim().is_empty()))
}

/// Whose traffic a rule is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Whose {
    /// This exe.
    Ours,
    /// Every program: Setup's program-specific delete can't remove it.
    AllPrograms,
    /// The program could not be read.
    Unknown,
    /// A path with this exe's file name that names a variable the machine
    /// has no value for: it may be this exe's.
    Unresolved,
    Other,
}

pub(crate) fn ours(rule: &Rule, exe: &Path, lookup: impl Fn(&str) -> Option<String>) -> bool {
    whose(rule, exe, lookup) == Whose::Ours
}

fn whose(rule: &Rule, exe: &Path, lookup: impl Fn(&str) -> Option<String>) -> Whose {
    match rule.program.as_deref() {
        None => Whose::Unknown,
        Some(program) if program.trim().is_empty() => Whose::AllPrograms,
        Some(program) => match expand_known(program, lookup) {
            Some(path) if same_path(&path, exe) => Whose::Ours,
            None if file_name(program) == file_name(&exe.to_string_lossy()) => Whose::Unresolved,
            _ => Whose::Other,
        },
    }
}

/// What the firewall does on one profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// An Allow rule for this exe or every program, and nothing certain
    /// that beats it.
    Allowed,
    /// An unscoped Block rule for this exe.
    Blocked,
    /// An unscoped Block rule for every program on the stream's port.
    BlockedForAllApps,
    /// The profile blocks all incoming connections.
    BlocksAll,
    /// Neither rule exists: Windows asks, or blocks quietly if it may not.
    NoRule,
    /// Windows Firewall is off on this profile: another firewall may be on.
    Off,
    /// An unscoped Block rule that may be this exe's: its path has this
    /// exe's file name but names a variable the machine has no value for.
    Uncertain,
}

impl Verdict {
    fn label(self) -> &'static str {
        match self {
            Verdict::Allowed => "allowed",
            Verdict::Blocked => "blocked",
            Verdict::BlockedForAllApps => "blocked_all_programs",
            Verdict::BlocksAll => "blocks_all",
            Verdict::NoRule => "no_rule",
            Verdict::Off => "off",
            Verdict::Uncertain => "uncertain",
        }
    }

    fn blocks(self) -> bool {
        matches!(
            self,
            Verdict::Blocked | Verdict::BlockedForAllApps | Verdict::BlocksAll
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct StreamProof {
    address: std::net::Ipv4Addr,
    policy: u64,
    // Assembly alone is enough to withhold a warning, never to say Ready.
    reception: Option<Reception>,
}

#[cfg(any(windows, test))]
impl StreamProof {
    fn new(
        address: std::net::Ipv4Addr,
        network: Network,
        exe: &Path,
        port: u16,
        profiles: &[Profile],
        rules: &[Rule],
    ) -> Self {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        // COM enumeration order is not part of the policy.
        let mut rules: Vec<_> = rules
            .iter()
            .map(|rule| {
                let mut key = DefaultHasher::new();
                rule.hash(&mut key);
                key.finish()
            })
            .collect();
        rules.sort_unstable();
        (network, exe, port, profiles, rules).hash(&mut hash);
        Self {
            address,
            policy: hash.finish(),
            reception: None,
        }
    }

    fn confirm(&mut self, source: crate::transport::link::PeerId, reception: Reception) {
        if source.link == crate::transport::link::LinkId::Udp
            && source.local_ip == Some(self.address)
        {
            self.reception = self.reception.max(Some(reception));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Reception {
    #[cfg(any(windows, test))]
    Assembled,
    Decoded,
}

#[derive(Default)]
struct Readings {
    report: Option<Report>,
    failed: bool,
    #[cfg(any(windows, test))]
    changed: Option<Instant>,
}

#[cfg(any(windows, test))]
impl Readings {
    fn invalidate(&mut self, now: Instant) {
        self.report = None;
        self.changed = Some(now);
    }

    fn current(&self, started: Instant) -> bool {
        self.changed.is_none_or(|at| started >= at)
    }

    fn reception(&self, decoded: bool, now: Instant) -> Option<Reception> {
        if !self.current(now) {
            return None;
        }
        // The iPad measures decode rate over the preceding second. Wait
        // until that entire sample belongs to the new network.
        let fresh = self
            .changed
            .is_none_or(|at| now.duration_since(at) > Duration::from_secs(1));
        Some(if decoded && fresh {
            Reception::Decoded
        } else {
            Reception::Assembled
        })
    }

    fn collect(&mut self, pending: &Pending) {
        if self.report.is_none() {
            return;
        }
        // Take both slots together. Nothing on the stream thread ever
        // takes the policy lock or waits for Windows to answer.
        let samples = std::mem::take(&mut *pending.lock());
        for (decoded, sample) in [false, true].into_iter().zip(samples) {
            let Some((source, at)) = sample else { continue };
            let Some(reception) = self.reception(decoded, at) else {
                continue;
            };
            if let Some(proof) = self.report.as_mut().and_then(|r| r.proof.as_mut()) {
                proof.confirm(source, reception);
            }
        }
    }
}

// One active session. A later assembly-only report must not overwrite
// a decode while the first policy read is still in progress.
#[cfg(any(windows, test))]
type Pending = parking_lot::Mutex<[Option<(crate::transport::link::PeerId, Instant)>; 2]>;

#[cfg(any(windows, test))]
static PENDING: Pending = parking_lot::Mutex::new([None; 2]);

#[cfg(any(windows, test))]
fn progressed(previous: Option<ReceiverReport>, report: ReceiverReport) -> bool {
    let completed = previous
        .filter(|r| r.stream_epoch == report.stream_epoch)
        .map_or(0, |r| r.frames_complete);
    report.frames_complete > completed
}

/// Called for this route's current epoch only, after sending video.
#[cfg(windows)]
pub(crate) fn streamed(
    source: crate::transport::link::PeerId,
    previous: Option<ReceiverReport>,
    report: ReceiverReport,
    now: Instant,
) {
    if source.link == crate::transport::link::LinkId::Udp
        && source.local_ip.is_some()
        && progressed(previous, report)
    {
        PENDING.lock()[usize::from(report.decode_fps_x10 > 0)] = Some((source, now));
    }
}

#[cfg(windows)]
pub(crate) fn network_changed() {
    LATEST.lock().invalidate(Instant::now());
    recheck_now();
}

/// What the firewall does to this exe's inbound UDP on each network in use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// Each profile in use, with its verdict.
    pub profiles: Vec<(u32, Verdict)>,
    /// The stream's port.
    pub port: u16,
    pub allow_rules: usize,
    /// Unscoped Block rules for this exe.
    pub block_rules: usize,
    /// Unscoped Block rules for every program that cover the stream's port.
    pub all_programs_block_rules: usize,
    /// Block rules that reach only some of the stream's traffic, or that
    /// could not be read whole.
    pub scoped_block_rules: usize,
    /// Allow rules for this exe or every program that may let IPsec
    /// traffic past Block rules (see [`judge`]).
    pub bypass_rules: usize,
    /// The PC has a home network address (see [`crate::network::Reach::Lan`]).
    pub lan: bool,
    // Never persisted or included in the policy summary.
    proof: Option<StreamProof>,
    discovery_blocked: bool,
    // Profile masks. A user's narrow permission must not be widened by a repair.
    scoped_allow: u32,
    wireless: u32,
    ethernet: u32,
    // In pairing order, with the verdict for each address's own profile.
    pub(crate) routes: Vec<(Ipv4Addr, Verdict)>,
}

/// A block on the displayed network that Setup or a single switch removes.
/// Only `Report::blocks_pairing` also considers other listening addresses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CertainBlock {
    /// Block rules for this exe, and on `all_blocked` networks "Blocks all
    /// incoming connections" as well.
    Rule { all_blocked: Vec<&'static str> },
    /// Only "Blocks all incoming connections", on these networks.
    AllIncoming(Vec<&'static str>),
}

impl Report {
    pub(crate) fn streamed(&self) -> bool {
        self.proof.as_ref().and_then(|p| p.reception) == Some(Reception::Decoded)
    }

    pub(crate) fn received(&self) -> bool {
        self.proof.as_ref().is_some_and(|p| p.reception.is_some())
    }

    #[cfg(any(windows, test))]
    fn keep_confirmation(&mut self, previous: &Self) {
        if let (Some(new), Some(old)) = (&mut self.proof, &previous.proof) {
            if old.address == new.address
                && old.policy == new.policy
                && self.profiles == previous.profiles
            {
                new.reception = old.reception;
            }
        }
    }

    pub(crate) fn shown_address(&self) -> Option<Ipv4Addr> {
        self.proof.as_ref().map(|p| p.address)
    }

    /// Automatic only. Don't displace the usual home address on suspicion.
    /// A small code might fit just one endpoint, so put a usable one first.
    pub(crate) fn pairing_address(
        &self,
        mut shown: SocketAddrV4,
        cards: &mut Vec<Ipv4Addr>,
    ) -> SocketAddrV4 {
        if self.port != shown.port()
            || self.shown_address() != Some(*shown.ip())
            || self.received()
            || self.bypass_rules != 0
        {
            return shown;
        }
        let blocked = |ip: &Ipv4Addr| self.routes.iter().any(|(addr, v)| addr == ip && v.blocks());
        cards.retain(|ip| !blocked(ip));
        if blocked(shown.ip()) {
            if let Some(&(ip, _)) = self
                .routes
                .iter()
                .filter(|(_, v)| !v.blocks())
                .min_by_key(|(_, v)| !matches!(v, Verdict::Allowed | Verdict::Off))
            {
                shown.set_ip(ip);
                if !cards.contains(&ip) {
                    cards.push(ip);
                }
            }
        }
        shown
    }

    pub(crate) fn has_scoped_allow(&self, bit: u32) -> bool {
        self.scoped_allow & bit != 0
    }

    #[cfg(any(windows, test))]
    fn map_routes(&mut self, networks: &Networks) {
        use crate::network::Kind;
        for &(ip, network, kind) in &networks.routes {
            let matched =
                network.and_then(|net| self.profiles.iter().find(|(bit, _)| *bit == net.profile));
            let allowed = match kind {
                Kind::Wifi => self.wireless,
                Kind::Ethernet => self.ethernet,
                _ => 0,
            };
            let verdict = match matched {
                Some((bit, Verdict::NoRule)) if allowed & bit != 0 => Verdict::Allowed,
                Some((_, v)) => *v,
                None => Verdict::Uncertain,
            };
            self.routes.push((ip, verdict));
        }
        if let Some(net) = networks.shown {
            self.profiles.retain(|(bit, _)| *bit == net.profile);
            if let Some(shown) = self.shown_address() {
                if let (Some((_, v)), Some((_, verdict))) = (
                    self.routes.iter().find(|(ip, _)| *ip == shown),
                    self.profiles.first_mut(),
                ) {
                    *verdict = *v;
                }
            }
        }
    }

    /// The whole picture in one word for the log.
    pub fn verdict(&self) -> &'static str {
        let blocking = self.profiles.iter().filter(|(_, v)| v.blocks()).count();
        let unsure = self.profiles.iter().any(|(_, v)| *v == Verdict::Uncertain);
        if unsure || (blocking > 0 && self.bypass_rules > 0) {
            "uncertain"
        } else if !self.profiles.is_empty() && blocking == self.profiles.len() {
            "blocked"
        } else if blocking > 0 {
            "partly_blocked"
        } else if self.profiles.iter().all(|(_, v)| *v == Verdict::Off) {
            "off"
        } else if self.profiles.iter().any(|(_, v)| *v == Verdict::NoRule) {
            "no_rule"
        } else {
            "allowed"
        }
    }

    /// A missing permission isn't proof of a block. Keep pairing available
    /// and let the user decide whether to add the rule. Permission for
    /// another active profile says nothing about an unidentified adapter.
    pub(crate) fn missing_permission(&self) -> bool {
        !self.received() && self.lan && self.verdict() == "no_rule" && self.bypass_rules == 0
    }

    /// A block certain for the network an iPad would use, and one Setup or
    /// a single switch removes: every profile in use is blocked by this
    /// exe's own rule or blocks all incoming connections, the PC has a home
    /// network address, and no Allow rule may let traffic past. Otherwise
    /// `None`, and the log line says what is known.
    pub fn certain_block(&self) -> Option<CertainBlock> {
        let fixable = |v: &Verdict| matches!(v, Verdict::Blocked | Verdict::BlocksAll);
        if self.received()
            || !self.lan
            || self.bypass_rules > 0
            || self.profiles.is_empty()
            || !self.profiles.iter().all(|(_, v)| fixable(v))
        {
            return None;
        }
        let all_blocked: Vec<_> = self
            .profiles
            .iter()
            .filter(|(_, v)| *v == Verdict::BlocksAll)
            .map(|(bit, _)| profile_name(*bit))
            .collect();
        Some(if all_blocked.len() == self.profiles.len() {
            CertainBlock::AllIncoming(all_blocked)
        } else {
            CertainBlock::Rule { all_blocked }
        })
    }

    /// A block on the displayed adapter does not rule out pairing on
    /// another one. A manual listener can only answer on its own address.
    pub(crate) fn for_listener(mut self, choice: &crate::network::ListenOn) -> Self {
        if *choice != crate::network::ListenOn::All {
            self.routes.clear();
        }
        self
    }

    pub(crate) fn has_alternative(&self) -> bool {
        self.routes.iter().any(|(_, verdict)| !verdict.blocks())
    }

    pub(crate) fn blocks_pairing(&self) -> bool {
        self.certain_block().is_some() && !self.has_alternative()
    }

    /// The log line: profile names, verdicts and counts only.
    pub fn summary(&self) -> String {
        let profiles: Vec<String> = self
            .profiles
            .iter()
            .map(|(bit, verdict)| format!("{}:{}", profile_name(*bit), verdict.label()))
            .collect();
        format!(
            "Windows Firewall: profiles=[{}] allow_rules={} block_rules={} all_programs_block_rules={} scoped_block_rules={} bypass_rules={} lan={} verdict={}",
            profiles.join(" "),
            self.allow_rules,
            self.block_rules,
            self.all_programs_block_rules,
            self.scoped_block_rules,
            self.bypass_rules,
            self.lan,
            self.verdict(),
        )
    }
}

pub fn profile_name(bit: u32) -> &'static str {
    match bit {
        DOMAIN => "domain",
        PRIVATE => "private",
        PUBLIC => "public",
        _ => "other",
    }
}

/// What `%name%` in a rule's program path stands for, from the machine's
/// own settings only: the known folders for Program Files, the Windows
/// folder and ProgramData, then the system environment in
/// `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment`.
/// Never this process's environment, which any user can change for their
/// own programs: a rule for another program must not look like this exe's,
/// to the verdict or to the elevated fix. A system value that names other
/// variables is expanded from these values too ([`resolve`]); one only a
/// user has is unknown.
#[cfg(windows)]
pub fn machine_env(name: &str) -> Option<String> {
    resolve(name, &windows_policy::machine_value)
}

/// Off Windows no rule has a path to expand.
#[cfg(not(windows))]
pub fn machine_env(_name: &str) -> Option<String> {
    None
}

/// A machine value as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stored {
    /// A known folder, or a REG_SZ value: as written, `%` and all.
    Literal(String),
    /// A REG_EXPAND_SZ value: its `%name%`s are machine values too.
    Expand(String),
}

/// How deep REG_EXPAND_SZ values may name one another.
pub const EXPAND_DEPTH: usize = 8;

/// How many `%name%`s one [`resolve`] may follow, counting repeats.
pub const MAX_REFERENCES: usize = 256;

/// The most text one expansion may make, in bytes: more than any path
/// Windows takes.
pub const MAX_EXPANDED: usize = 32 * 1024;

/// `name`'s value among the machine values `stored`, each REG_EXPAND_SZ
/// value's own `%name%`s resolved the same way, each name once. `None` when
/// `name`, or a value it names, has no machine value, when values name each
/// other in a cycle, when more than [`EXPAND_DEPTH`] of them nest, or when
/// it takes more than [`MAX_REFERENCES`] or makes more than
/// [`MAX_EXPANDED`].
pub fn resolve(name: &str, stored: &impl Fn(&str) -> Option<Stored>) -> Option<String> {
    Resolving {
        stored,
        known: std::collections::HashMap::new(),
        expanding: Vec::new(),
        references: 0,
    }
    .value(name)
}

struct Resolving<'a, F> {
    stored: &'a F,
    /// Each name resolved so far. Any `None` fails the whole resolve, so
    /// remembering one is never wrong.
    known: std::collections::HashMap<String, Option<String>>,
    expanding: Vec<String>,
    references: usize,
}

impl<F: Fn(&str) -> Option<Stored>> Resolving<'_, F> {
    fn value(&mut self, name: &str) -> Option<String> {
        self.references += 1;
        if self.references > MAX_REFERENCES {
            return None;
        }
        let key = name.to_lowercase();
        if let Some(known) = self.known.get(&key) {
            return known.clone();
        }
        let value = match (self.stored)(name) {
            None => None,
            Some(Stored::Literal(value)) => Some(value),
            Some(Stored::Expand(value)) => {
                if self.expanding.len() >= EXPAND_DEPTH || self.expanding.contains(&key) {
                    return None;
                }
                self.expanding.push(key.clone());
                let expanded = expand_known(&value, |inner| self.value(inner));
                self.expanding.pop();
                expanded
            }
        };
        self.known.insert(key, value.clone());
        value
    }
}

/// `path` with every `%NAME%` replaced with `lookup(NAME)`, as Windows
/// stores a rule made in its own window (`%ProgramFiles%\...`), or `None` if
/// one has no value or it would make more than [`MAX_EXPANDED`]. `%%` and a
/// lone `%` stay as written.
fn expand_known(path: &str, mut lookup: impl FnMut(&str) -> Option<String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = path;
    while let Some(start) = rest.find('%') {
        let Some(len) = rest[start + 1..].find('%') else {
            break;
        };
        let name = &rest[start + 1..start + 1 + len];
        out.push_str(&rest[..start]);
        if name.is_empty() {
            out.push_str("%%");
        } else {
            out.push_str(&lookup(name)?);
        }
        if out.len() > MAX_EXPANDED {
            return None;
        }
        rest = &rest[start + len + 2..];
    }
    out.push_str(rest);
    Some(out).filter(|out| out.len() <= MAX_EXPANDED)
}

/// A path as Windows compares it: no quotes or `\\?\`, backslashes, no case.
fn plain(path: &str) -> String {
    let path = path
        .trim()
        .trim_matches('"')
        .replace('/', "\\")
        .to_lowercase();
    path.strip_prefix(r"\\?\")
        .map(str::to_string)
        .unwrap_or(path)
}

fn same_path(path: &str, exe: &Path) -> bool {
    let exe = plain(&exe.to_string_lossy());
    !exe.is_empty() && plain(path) == exe
}

/// The last part of a path, as Windows compares it.
fn file_name(path: &str) -> String {
    let path = plain(path);
    path.rsplit('\\').next().unwrap_or_default().to_string()
}

/// Whether a rule's program is `exe`. Windows compares paths without case,
/// and its prompt stores them in lower case.
pub fn same_program(program: &str, exe: &Path, lookup: impl Fn(&str) -> Option<String>) -> bool {
    expand_known(program, lookup).is_some_and(|path| same_path(&path, exe))
}

/// The verdict on each profile for inbound UDP to `exe` on `port`. Windows
/// lets "block all" beat every rule and a Block rule beat every Allow rule.
/// Only a Block rule, for this exe or every program, that reaches all of
/// the stream's traffic and was read whole is a block.
pub fn judge(
    profiles: &[Profile],
    rules: &[Rule],
    exe: &Path,
    port: u16,
    lan: bool,
    lookup: impl Fn(&str) -> Option<String>,
) -> Report {
    let on: u32 = profiles.iter().filter(|p| p.on).map(|p| p.bit).sum();
    let relevant: Vec<(&Rule, Whose, Reach)> = rules
        .iter()
        .filter(|r| r.enabled && r.udp)
        .map(|r| (r, whose(r, exe, &lookup), reach(r, port)))
        .filter(|(_, whose, reach)| *whose != Whose::Other && *reach != Reach::None)
        .collect();
    let count = |mask: u32, wanted: &dyn Fn(&Rule, Whose, Reach) -> bool| {
        relevant
            .iter()
            .filter(|(r, whose, reach)| r.profiles & mask != 0 && wanted(r, *whose, *reach))
            .count()
    };
    // Windows has many Allow rules for every program, each limited to a
    // service or some addresses: only an unscoped one lets any app in.
    let allows = |r: &Rule, whose, reach| {
        r.allow
            && ((whose == Whose::Ours && applies_on(r, None))
                || (whose == Whose::AllPrograms && reach == Reach::All))
    };
    let mut scoped_allow = 0;
    let mut wireless = 0;
    let mut ethernet = 0;
    for &(rule, whose, scope) in &relevant {
        if !rule.allow || whose != Whose::Ours || scope != Reach::Some {
            continue;
        }
        scoped_allow |= rule.profiles;
        if applies_on(rule, Some("Wireless")) {
            wireless |= rule.profiles;
        }
        if applies_on(rule, Some("Lan")) {
            ethernet |= rule.profiles;
        }
    }
    let ours = |r: &Rule, whose, reach| !r.allow && whose == Whose::Ours && reach == Reach::All;
    let everyone =
        |r: &Rule, whose, reach| !r.allow && whose == Whose::AllPrograms && reach == Reach::All;
    let unsure = |r: &Rule, whose, reach| {
        !r.allow && (matches!(whose, Whose::Unknown | Whose::Unresolved) || reach == Reach::Some)
    };
    let maybe_ours =
        |r: &Rule, whose, reach| !r.allow && whose == Whose::Unresolved && reach == Reach::All;
    // An Allow rule that asks for IPsec (SecureFlags) can come with
    // "Override block rules": IPsec-authenticated traffic then gets past
    // Block rules for the exe. iPads never authenticate, so it changes
    // nothing for them, but the COM API doesn't say whether the override is
    // set: any such rule, or one whose flags couldn't be read, makes a block
    // uncertain. Protocol and port aren't looked at: fewer warnings, never
    // a wrong one.
    let bypass_rules = rules
        .iter()
        .filter(|r| {
            r.enabled
                && r.allow
                && r.secure_flags != Some(0)
                && matches!(whose(r, exe, &lookup), Whose::Ours | Whose::AllPrograms)
        })
        .count();
    let verdicts = profiles
        .iter()
        .map(|p| {
            let verdict = if !p.on {
                Verdict::Off
            } else if p.block_all_inbound {
                Verdict::BlocksAll
            } else if count(p.bit, &everyone) > 0 {
                Verdict::BlockedForAllApps
            } else if count(p.bit, &ours) > 0 {
                Verdict::Blocked
            } else if count(p.bit, &maybe_ours) > 0 {
                Verdict::Uncertain
            } else if count(p.bit, &allows) > 0 {
                Verdict::Allowed
            } else {
                Verdict::NoRule
            };
            (p.bit, verdict)
        })
        .collect();
    Report {
        profiles: verdicts,
        port,
        allow_rules: count(on, &allows),
        block_rules: count(on, &ours),
        all_programs_block_rules: count(on, &everyone),
        scoped_block_rules: count(on, &unsure),
        bypass_rules,
        lan,
        proof: None,
        discovery_blocked: false,
        scoped_allow,
        wireless,
        ethernet,
        routes: Vec::new(),
    }
}

/// A rule specific to discovery can keep the PC out of the list while
/// the stream still works. A missing rule alone doesn't establish this.
#[cfg(any(windows, test))]
fn discovery_blocked(profiles: &[Profile], rules: &[Rule], exe: &Path) -> bool {
    let report = judge(profiles, rules, exe, 5353, true, machine_env);
    report.verdict() == "blocked"
}

pub(crate) fn discovery_allowed() -> bool {
    let current = LATEST.lock();
    current.failed || !current.report.as_ref().is_some_and(|r| r.discovery_blocked)
}

static LATEST: std::sync::LazyLock<parking_lot::Mutex<Readings>> =
    std::sync::LazyLock::new(Default::default);

/// Set to read the policy again now rather than at the next [`RECHECK`].
static RECHECK_NOW: (Mutex<bool>, std::sync::Condvar) =
    (Mutex::new(false), std::sync::Condvar::new());

/// Reads the policy again at once (after "Fix it" ran), on the thread
/// [`watch`] started. Returns the [`read_count`] at which that read is done:
/// one going on already may have seen the policy as it was.
pub fn recheck_now() -> u64 {
    let (wanted, wake) = &RECHECK_NOW;
    let mut wanted = wanted
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Counted before the thread can wake for this request.
    let next = BEGUN.load(std::sync::atomic::Ordering::Acquire) + 1;
    *wanted = true;
    wake.notify_all();
    next
}

/// A read starts: see [`BEGUN`].
#[cfg(any(windows, test))]
fn begin_read() {
    BEGUN.fetch_add(1, std::sync::atomic::Ordering::Release);
}

/// Waits up to `timeout`, or until [`recheck_now`].
#[cfg(any(windows, test))]
fn wait_for_recheck(timeout: Duration) {
    let (wanted, wake) = &RECHECK_NOW;
    let Ok(guard) = wanted.lock() else {
        return;
    };
    if let Ok((mut guard, _)) = wake.wait_timeout_while(guard, timeout, |wanted| !*wanted) {
        *guard = false;
    }
}

/// Reads begun and done. One thread takes them, one at a time, so the
/// n-th begun is the n-th done.
static BEGUN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Even an unchanged or failed read completes an explicit check.
pub fn read_count() -> u64 {
    READS.load(std::sync::atomic::Ordering::Acquire)
}

/// The last reading, if the last read worked. `None` off Windows.
pub fn latest() -> Option<Report> {
    let current = LATEST.lock();
    #[cfg(any(windows, test))]
    let mut current = current;
    if current.failed {
        return None;
    }
    #[cfg(any(windows, test))]
    current.collect(&PENDING);
    current.report.clone()
}

/// Unit tests and debug builds can set the last reading on the home page.
#[cfg(any(test, debug_assertions))]
#[doc(hidden)]
pub fn set_test_report(report: Option<Report>) {
    LATEST.lock().report = report;
}

/// Takes one read's result: stores and logs a report when it changes, and
/// hides it when the read failed, so an old block never stays on screen.
/// The first failure in a row is a warning.
#[cfg(any(windows, test))]
fn observe(started: Instant, read: Result<Report, String>) {
    let mut current = LATEST.lock();
    READS.fetch_add(1, std::sync::atomic::Ordering::Release);
    if !current.current(started) {
        return;
    }
    match read {
        Ok(mut report) => {
            current.failed = false;
            current.collect(&PENDING);
            if let Some(previous) = current.report.as_ref() {
                report.keep_confirmation(previous);
            }
            if current.report.as_ref() == Some(&report) {
                return;
            }
            let line = report.summary();
            // What the home page may warn about shows up in the diagnostics.
            if report.verdict() == "allowed" {
                info!("{line}");
            } else {
                warn!("{line}");
            }
            current.report = Some(report);
            current.collect(&PENDING);
        }
        Err(error) => {
            // Hide the old report. Only an identical successful reread
            // can reuse its proof, and a network change still clears it.
            if !std::mem::replace(&mut current.failed, true) {
                warn!(%error, "Could not read the Windows Firewall policy");
            }
        }
    }
}

/// Reads the policy for the stream's `port` now and every [`RECHECK`] on
/// its own thread.
pub fn watch(port: u16) {
    #[cfg(windows)]
    {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let _ = std::thread::Builder::new()
            .name("firewall".into())
            .spawn(move || loop {
                let started = Instant::now();
                begin_read();
                let address = crate::stats::PIPELINE_STATS.lock().listen_addr.clone();
                let shown = address
                    .parse::<std::net::SocketAddrV4>()
                    .ok()
                    .map(|a| *a.ip());
                let read = windows_policy::read(&exe, port, shown).map_err(|e| e.to_string());
                observe(started, read);
                wait_for_recheck(RECHECK);
            });
    }
    #[cfg(not(windows))]
    let _ = port;
}

/// A network and its adapter are separate identities. A Wi-Fi card
/// can join another network without Windows changing its adapter id.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Network {
    adapter: u128,
    network: u128,
    profile: u32,
}

#[cfg(any(windows, test))]
fn select_network(
    profiles: &[Profile],
    adapters: &[Option<u128>],
    connections: &[Network],
) -> Option<Network> {
    let [Some(id)] = adapters else { return None };
    let mut matches = connections.iter().filter(|n| n.adapter == *id);
    let selected = *matches.next()?;
    if matches.next().is_some() || !profiles.iter().any(|p| p.bit == selected.profile) {
        return None;
    }
    Some(selected)
}

#[cfg(any(windows, test))]
struct Networks {
    lan: bool,
    shown: Option<Network>,
    routes: Vec<(Ipv4Addr, Option<Network>, crate::network::Kind)>,
}

#[cfg(any(windows, test))]
fn networks(
    profiles: &[Profile],
    shown: Option<Ipv4Addr>,
    cards: &[crate::network::Adapter],
    ids: &[Option<u128>],
    links: &[Network],
    default_route: Option<std::net::IpAddr>,
) -> Networks {
    use crate::network::{home_addresses_of, rank, Kind, Reach};
    let identify = |ip| {
        let matches: Vec<_> = cards
            .iter()
            .zip(ids)
            .filter(|(card, _)| card.up && card.ipv4.contains(&ip))
            .map(|(_, &id)| id)
            .collect();
        select_network(profiles, &matches, links)
    };
    let mut addresses = home_addresses_of(cards);
    addresses.retain(Ipv4Addr::is_private);
    // The iPad accepts only private LAN alternatives. A VPN can be the
    // primary address, and so can whatever has the default route: a virtual
    // card is the PC's real one behind an external switch.
    for card in cards.iter().filter(|card| card.up) {
        for &ip in &card.ipv4 {
            if (card.kind == Kind::Vpn || default_route == Some(ip.into()))
                && !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_link_local()
                && !addresses.contains(&ip)
            {
                addresses.push(ip);
            }
        }
    }
    Networks {
        lan: rank(cards).iter().any(|a| a.reach == Reach::Lan),
        shown: shown.and_then(identify),
        routes: addresses
            .into_iter()
            .map(|ip| {
                let kind = cards
                    .iter()
                    .find(|card| card.up && card.ipv4.contains(&ip))
                    .map_or(Kind::Other, |card| card.kind);
                (ip, identify(ip), kind)
            })
            .collect(),
    }
}

#[cfg(windows)]
pub(crate) mod windows_policy {
    use std::path::Path;

    use windows::core::{IUnknown, Interface, VARIANT};
    use windows::Win32::Foundation::E_FAIL;
    use windows::Win32::NetworkManagement::WindowsFirewall::{
        INetFwPolicy2, INetFwRule, INetFwRule3, NetFwPolicy2, NET_FW_ACTION_ALLOW,
        NET_FW_PROFILE_TYPE2, NET_FW_RULE_DIR_IN,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Ole::IEnumVARIANT;

    use super::{
        judge, rule_from, Field, Profile, Report, Rule, RuleSource, Stored, DOMAIN, PRIVATE, PUBLIC,
    };

    /// VT_DISPATCH: what the rule enumerator hands out.
    const VT_DISPATCH: u16 = 9;

    pub(crate) struct Apartment;

    impl Apartment {
        pub(crate) fn new() -> windows::core::Result<Self> {
            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
            Ok(Self)
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    fn connections() -> windows::core::Result<Vec<super::Network>> {
        use windows::Win32::Networking::NetworkListManager::{
            INetworkListManager, NetworkListManager, NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED,
            NLM_NETWORK_CATEGORY_PRIVATE, NLM_NETWORK_CATEGORY_PUBLIC,
        };
        let manager: INetworkListManager = unsafe {
            CoCreateInstance(
                &NetworkListManager,
                None,
                windows::Win32::System::Com::CLSCTX_ALL,
            )?
        };
        let links = unsafe { manager.GetNetworkConnections()? };
        let mut result = Vec::new();
        loop {
            let mut item = [None];
            let mut count = 0;
            unsafe { links.Next(&mut item, Some(&mut count))? };
            let [Some(link)] = item else { break };
            let network = unsafe { link.GetNetwork()? };
            let profile = match unsafe { network.GetCategory()? } {
                NLM_NETWORK_CATEGORY_PRIVATE => PRIVATE,
                NLM_NETWORK_CATEGORY_PUBLIC => PUBLIC,
                NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED => DOMAIN,
                _ => return Err(E_FAIL.into()),
            };
            result.push(super::Network {
                adapter: unsafe { link.GetAdapterId()? }.to_u128(),
                network: unsafe { network.GetNetworkId()? }.to_u128(),
                profile,
            });
        }
        Ok(result)
    }

    fn networks(profiles: &[Profile], shown: Option<std::net::Ipv4Addr>) -> super::Networks {
        use windows::Win32::NetworkManagement::IpHelper::ConvertInterfaceLuidToGuid;
        let mut ids = Vec::new();
        let cards = crate::network::native_adapters(|card, native| {
            let mut id = windows::core::GUID::zeroed();
            let ok = unsafe { ConvertInterfaceLuidToGuid(&native.Luid, &mut id) }.is_ok();
            ids.push(ok.then(|| id.to_u128()));
            card
        })
        .unwrap_or_default();
        super::networks(
            profiles,
            shown,
            &cards,
            &ids,
            &connections().unwrap_or_default(),
            crate::network::default_route(),
        )
    }

    pub fn read(
        exe: &Path,
        port: u16,
        shown: Option<std::net::Ipv4Addr>,
    ) -> windows::core::Result<Report> {
        let _apartment = Apartment::new()?;
        let policy: INetFwPolicy2 =
            unsafe { CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)? };
        let profiles = current_profiles(&policy)?;
        let networks = networks(&profiles, shown);
        let selected = networks.shown;
        let mut active = profiles.clone();
        if let Some(net) = selected {
            active.retain(|p| p.bit == net.profile);
        }
        let rules = inbound_rules(&policy)?;
        let mut report = judge(
            &profiles,
            &rules,
            exe,
            port,
            networks.lan,
            super::machine_env,
        );
        if let (Some(address), Some(network)) = (shown, selected) {
            report.proof = Some(super::StreamProof::new(
                address, network, exe, port, &active, &rules,
            ));
        }
        // An administrator may have changed the default for a profile.
        for (bit, verdict) in &mut report.profiles {
            if *verdict == super::Verdict::NoRule {
                let profile = NET_FW_PROFILE_TYPE2(*bit as i32);
                match unsafe { policy.get_DefaultInboundAction(profile) } {
                    Ok(NET_FW_ACTION_ALLOW) => *verdict = super::Verdict::Allowed,
                    Err(_) => *verdict = super::Verdict::Uncertain,
                    _ => {}
                }
            }
        }
        report.discovery_blocked = super::discovery_blocked(&active, &rules, exe);
        report.map_routes(&networks);
        Ok(report)
    }

    #[test]
    #[ignore = "reads this PC's network profiles"]
    fn native_displayed_profile() {
        let _apartment = Apartment::new().unwrap();
        let policy: INetFwPolicy2 =
            unsafe { CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER).unwrap() };
        let profiles = current_profiles(&policy).unwrap();
        let address = crate::gui::detect_local_ip(44510)
            .parse::<std::net::SocketAddrV4>()
            .unwrap();
        let selected = networks(&profiles, Some(*address.ip())).shown.unwrap();
        assert!(profiles.iter().any(|p| p.bit == selected.profile));
        println!(
            "Displayed profile: {}",
            super::profile_name(selected.profile)
        );
    }

    /// One machine value as stored, for [`super::resolve`].
    pub(crate) fn machine_value(name: &str) -> Option<Stored> {
        use windows::Win32::UI::Shell::{
            FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesCommon,
            FOLDERID_ProgramFilesCommonX64, FOLDERID_ProgramFilesCommonX86,
            FOLDERID_ProgramFilesX64, FOLDERID_ProgramFilesX86, FOLDERID_Windows,
        };
        let folder = match name.to_ascii_lowercase().as_str() {
            "programfiles" => FOLDERID_ProgramFiles,
            "programw6432" => FOLDERID_ProgramFilesX64,
            "programfiles(x86)" => FOLDERID_ProgramFilesX86,
            "commonprogramfiles" => FOLDERID_ProgramFilesCommon,
            "commonprogramw6432" => FOLDERID_ProgramFilesCommonX64,
            "commonprogramfiles(x86)" => FOLDERID_ProgramFilesCommonX86,
            "systemroot" | "windir" => FOLDERID_Windows,
            "programdata" | "allusersprofile" => FOLDERID_ProgramData,
            "systemdrive" => {
                return known_folder(&FOLDERID_Windows)
                    .and_then(|windows| windows.get(..2).map(str::to_string))
                    .filter(|drive| drive.ends_with(':'))
                    .map(Stored::Literal)
            }
            _ => return system_variable(name),
        };
        known_folder(&folder).map(Stored::Literal)
    }

    fn known_folder(id: &windows::core::GUID) -> Option<String> {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DEFAULT};
        let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, HANDLE::default()) }.ok()?;
        let text = unsafe { path.to_string() }.ok();
        unsafe { CoTaskMemFree(Some(path.0 as *const _)) };
        text
    }

    /// A value of the system environment as stored, never expanded by
    /// Windows: that would use this process's environment.
    fn system_variable(name: &str) -> Option<Stored> {
        use windows::core::{w, PCWSTR};
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::{
            RegGetValueW, HKEY_LOCAL_MACHINE, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RRF_NOEXPAND,
            RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
        };
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let mut value = [0u16; 1024];
        let mut bytes = std::mem::size_of_val(&value) as u32;
        let mut kind = REG_VALUE_TYPE::default();
        let result = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                w!(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
                Some(&mut kind),
                Some(value.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        if result != ERROR_SUCCESS {
            return None;
        }
        let length = value.iter().position(|&c| c == 0).unwrap_or(value.len());
        let value = String::from_utf16_lossy(&value[..length]);
        match kind {
            REG_SZ => Some(Stored::Literal(value)),
            REG_EXPAND_SZ => Some(Stored::Expand(value)),
            _ => None,
        }
    }

    /// The profiles of the networks in use now, as the verdict sees them.
    pub(crate) fn current_profiles(policy: &INetFwPolicy2) -> windows::core::Result<Vec<Profile>> {
        let current = unsafe { policy.CurrentProfileTypes()? } as u32;
        let mut profiles = Vec::new();
        for bit in [DOMAIN, PRIVATE, PUBLIC] {
            if current & bit == 0 {
                continue;
            }
            let profile = NET_FW_PROFILE_TYPE2(bit as i32);
            profiles.push(Profile {
                bit,
                on: unsafe { policy.get_FirewallEnabled(profile)? }.as_bool(),
                block_all_inbound: unsafe { policy.get_BlockAllInboundTraffic(profile)? }.as_bool(),
            });
        }
        Ok(profiles)
    }

    impl RuleSource for INetFwRule {
        fn inbound(&self) -> Result<bool, String> {
            Ok(unsafe { self.Direction() }.map_err(|e| e.to_string())? == NET_FW_RULE_DIR_IN)
        }

        fn allow(&self) -> Result<bool, String> {
            Ok(unsafe { self.Action() }.map_err(|e| e.to_string())? == NET_FW_ACTION_ALLOW)
        }

        fn enabled(&self) -> Result<bool, String> {
            Ok(unsafe { self.Enabled() }
                .map_err(|e| e.to_string())?
                .as_bool())
        }

        fn protocol(&self) -> Result<i32, String> {
            unsafe { self.Protocol() }.map_err(|e| e.to_string())
        }

        fn profiles(&self) -> Result<i32, String> {
            unsafe { self.Profiles() }.map_err(|e| e.to_string())
        }

        fn text(&self, field: Field) -> Result<String, String> {
            let value = unsafe {
                match field {
                    Field::Program => self.ApplicationName(),
                    Field::LocalPorts => self.LocalPorts(),
                    Field::RemotePorts => self.RemotePorts(),
                    Field::LocalAddresses => self.LocalAddresses(),
                    Field::RemoteAddresses => self.RemoteAddresses(),
                    Field::InterfaceTypes => self.InterfaceTypes(),
                    Field::Service => self.ServiceName(),
                    restriction => {
                        let rule3: INetFwRule3 = self.cast().map_err(|e| e.to_string())?;
                        match restriction {
                            Field::Package => rule3.LocalAppPackageId(),
                            Field::LocalUserOwner => rule3.LocalUserOwner(),
                            Field::LocalUsers => rule3.LocalUserAuthorizedList(),
                            Field::RemoteUsers => rule3.RemoteUserAuthorizedList(),
                            _ => rule3.RemoteMachineAuthorizedList(),
                        }
                    }
                }
            };
            value.map(|v| v.to_string()).map_err(|e| e.to_string())
        }

        fn interfaces_listed(&self) -> Result<bool, String> {
            Ok(!unsafe { self.Interfaces() }
                .map_err(|e| e.to_string())?
                .is_empty())
        }

        fn secure_flags(&self) -> Result<i32, String> {
            let rule3: INetFwRule3 = self.cast().map_err(|e| e.to_string())?;
            unsafe { rule3.SecureFlags() }.map_err(|e| e.to_string())
        }
    }

    /// Every inbound rule, each with what could be read of it.
    fn inbound_rules(policy: &INetFwPolicy2) -> windows::core::Result<Vec<Rule>> {
        let mut rules = Vec::new();
        for_each_rule(policy, |rule| {
            if let Some(rule) = rule_from(rule).map_err(|e| windows::core::Error::new(E_FAIL, e))? {
                rules.push(rule);
            }
            Ok(())
        })?;
        Ok(rules)
    }

    /// Hands every rule of the policy, in any direction, to `each`.
    pub(crate) fn for_each_rule(
        policy: &INetFwPolicy2,
        mut each: impl FnMut(&INetFwRule) -> windows::core::Result<()>,
    ) -> windows::core::Result<()> {
        let all = unsafe { policy.Rules()? };
        let rules: IEnumVARIANT = unsafe { all._NewEnum()? }.cast()?;
        loop {
            let mut item = [VARIANT::default()];
            let mut fetched = 0;
            unsafe { rules.Next(&mut item, &mut fetched).ok()? };
            if fetched == 0 {
                break;
            }
            let raw = item[0].as_raw();
            let (vt, pointer) = unsafe {
                (
                    raw.Anonymous.Anonymous.vt,
                    raw.Anonymous.Anonymous.Anonymous.pdispVal,
                )
            };
            if vt != VT_DISPATCH {
                continue;
            }
            // IDispatch is an IUnknown; the VARIANT keeps its reference.
            let Some(unknown) = (unsafe { IUnknown::from_raw_borrowed(&pointer) }) else {
                continue;
            };
            let Ok(rule) = unknown.cast::<INetFwRule>() else {
                continue;
            };
            each(&rule)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const EXE: &str = r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe";
    const PORT: u16 = 9876;

    /// The machine's values come from the machine: a variable only this
    /// process has, or only a user has, is unknown.
    #[cfg(windows)]
    #[test]
    fn machine_values_never_come_from_this_process() {
        const OWN: &str = "EM_FIREWALL_MACHINE_TEST";
        std::env::set_var(OWN, r"C:\Program Files");
        assert_eq!(machine_env(OWN), None);
        std::env::remove_var(OWN);
        for name in ["USERPROFILE", "LOCALAPPDATA", "APPDATA"] {
            assert_eq!(machine_env(name), None, "{name}");
        }
        for name in ["ProgramFiles", "SystemRoot", "windir", "ProgramData"] {
            let value = machine_env(name).unwrap_or_else(|| panic!("{name}"));
            assert!(Path::new(&value).is_dir(), "{name}");
        }
        let drive = machine_env("SystemDrive").unwrap();
        assert!(machine_env("SystemRoot").unwrap().starts_with(&drive));
    }

    fn env(name: &str) -> Option<String> {
        match name.to_lowercase().as_str() {
            "programfiles" => Some(r"C:\Program Files".into()),
            _ => None,
        }
    }

    fn on(bit: u32) -> Profile {
        Profile {
            bit,
            on: true,
            block_all_inbound: false,
        }
    }

    /// The installer's rule: all profiles, UDP.
    fn installer_rule() -> Rule {
        Rule::unscoped(EXE, true, 0x7fff_ffff)
    }

    /// What Windows adds when its prompt is dismissed: lower case, the
    /// profiles in use then, no other scope.
    fn prompt_block(profiles: u32) -> Rule {
        Rule::unscoped(&EXE.to_lowercase(), false, profiles)
    }

    fn report(profiles: &[Profile], rules: &[Rule]) -> Report {
        judge(profiles, rules, &PathBuf::from(EXE), PORT, true, env)
    }

    fn verdicts(profiles: &[Profile], rules: &[Rule]) -> Vec<Verdict> {
        report(profiles, rules)
            .profiles
            .iter()
            .map(|(_, v)| *v)
            .collect()
    }

    #[test]
    fn a_wireless_permission_does_not_cover_ethernet_on_the_same_profile() {
        use crate::network::Kind;
        let wifi = Ipv4Addr::new(192, 168, 1, 3);
        let wired = Ipv4Addr::new(10, 0, 0, 2);
        let net = Network {
            adapter: 1,
            network: 2,
            profile: PUBLIC,
        };
        let mut rule = Rule::unscoped(EXE, true, PUBLIC);
        rule.interface_types = Some("Wireless".into());
        let mut r = report(&[on(PUBLIC)], &[rule]);
        assert!(r.missing_permission());
        r.map_routes(&Networks {
            lan: true,
            shown: Some(net),
            routes: vec![
                (wired, Some(net), Kind::Ethernet),
                (wifi, Some(Network { adapter: 2, ..net }), Kind::Wifi),
            ],
        });
        assert_eq!(
            r.routes,
            [(wired, Verdict::NoRule), (wifi, Verdict::Allowed)]
        );
        assert!(r.has_scoped_allow(PUBLIC));
    }

    #[test]
    fn a_permission_on_an_unidentified_network_may_still_be_missing_at_home() {
        let exe = Path::new(r"C:\Current\Host.exe");
        let home = Rule::unscoped(&exe.to_string_lossy(), true, PRIVATE);
        let read = |profiles: &[Profile]| {
            judge(profiles, std::slice::from_ref(&home), exe, 2345, true, env)
        };
        let both = read(&[on(PRIVATE), on(PUBLIC)]);
        assert_eq!(both.verdict(), "no_rule");
        assert!(both.missing_permission());
        assert!(!read(&[on(PRIVATE)]).missing_permission());
        assert!(read(&[on(PUBLIC)]).missing_permission());
    }

    #[test]
    fn a_network_change_invalidates_even_a_read_in_progress() {
        let start = Instant::now();
        let mut current = Readings {
            report: Some(report(&[on(PUBLIC)], &[])),
            ..Readings::default()
        };
        let change = start + Duration::from_secs(1);
        current.invalidate(change);
        assert!(current.report.is_none());
        assert!(!current.current(start));
        assert!(current.current(change + Duration::from_millis(1)));
    }

    #[test]
    fn cumulative_assembly_and_the_last_networks_decode_rate_are_not_proof() {
        let mut current = Readings::default();
        let change = Instant::now();
        current.invalidate(change);
        let old = ReceiverReport {
            stream_epoch: 1,
            frames_complete: 12,
            decode_fps_x10: 600,
            ..Default::default()
        };
        let next = ReceiverReport {
            frames_complete: 13,
            ..old
        };
        let later = change + Duration::from_secs(2);
        assert!(!progressed(Some(old), old));
        assert!(progressed(Some(old), next));
        assert_eq!(
            current.reception(next.decode_fps_x10 > 0, change),
            Some(Reception::Assembled)
        );
        assert_eq!(
            current.reception(next.decode_fps_x10 > 0, later),
            Some(Reception::Decoded)
        );
        let legacy = ReceiverReport {
            decode_fps_x10: 0,
            ..next
        };
        assert_eq!(
            current.reception(legacy.decode_fps_x10 > 0, later),
            Some(Reception::Assembled)
        );
    }

    #[test]
    fn a_short_stream_before_the_first_read_survives_reordered_rules() {
        use crate::transport::link::PeerId;
        let start = Instant::now();
        let address = Ipv4Addr::new(192, 168, 1, 2);
        let mut device = PeerId::udp("192.168.1.3:44510".parse().unwrap());
        device.local_ip = Some(address);
        let pending = Pending::new([
            Some((device, start + Duration::from_secs(1))),
            Some((device, start)),
        ]);
        let mut current = Readings::default();
        current.collect(&pending);
        let mut rules = [
            Rule::unscoped("a.exe", true, PUBLIC),
            Rule::unscoped("b.exe", true, PUBLIC),
        ];
        let reading = |rules: &[Rule]| {
            let net = Network {
                adapter: 1,
                network: 2,
                profile: PUBLIC,
            };
            let mut r = report(&[on(PUBLIC)], rules);
            r.proof = Some(StreamProof::new(
                address,
                net,
                Path::new(EXE),
                PORT,
                &[on(PUBLIC)],
                rules,
            ));
            r
        };
        current.report = Some(reading(&rules));
        current.collect(&pending);
        let previous = current.report.as_ref().unwrap();
        assert!(previous.streamed());
        rules.reverse();
        let mut next = reading(&rules);
        next.keep_confirmation(previous);
        assert!(next.streamed());
        assert!(!next.missing_permission());

        pending.lock()[1] = Some((device, start));
        current.invalidate(start + Duration::from_secs(2));
        current.report = Some(reading(&rules));
        current.collect(&pending);
        assert!(current.report.unwrap().missing_permission());
    }

    #[test]
    fn a_confirmed_picture_silences_only_the_unchanged_network() {
        use crate::transport::link::PeerId;
        let address = std::net::Ipv4Addr::new(192, 168, 1, 2);
        let home = Network {
            adapter: 1,
            network: 10,
            profile: PUBLIC,
        };
        let reading = |net: Network, exe: &str, port, rules: &[Rule]| {
            let profiles = [on(net.profile)];
            let mut report = judge(&profiles, rules, Path::new(exe), port, true, env);
            report.proof = Some(StreamProof::new(
                address,
                net,
                Path::new(exe),
                port,
                &profiles,
                rules,
            ));
            report
        };
        let mut previous = reading(home, EXE, PORT, &[]);
        let mut device = PeerId::udp("192.168.1.8:23001".parse().unwrap());
        for ip in [None, Some([100, 64, 0, 2].into())] {
            device.local_ip = ip;
            previous
                .proof
                .as_mut()
                .unwrap()
                .confirm(device, Reception::Decoded);
        }
        previous
            .proof
            .as_mut()
            .unwrap()
            .confirm(PeerId::usb(1), Reception::Decoded);
        assert!(previous.missing_permission());
        device.local_ip = Some(address);
        previous
            .proof
            .as_mut()
            .unwrap()
            .confirm(device, Reception::Assembled);
        assert!(!previous.streamed());
        assert!(!previous.missing_permission());
        previous
            .proof
            .as_mut()
            .unwrap()
            .confirm(device, Reception::Decoded);
        assert!(!previous.missing_permission());
        let mut next = reading(home, EXE, PORT, &[]);
        next.keep_confirmation(&previous);
        assert!(next.streamed());
        for mut changed in [
            reading(Network { adapter: 3, ..home }, EXE, PORT, &[]),
            reading(
                Network {
                    network: 11,
                    ..home
                },
                EXE,
                PORT,
                &[],
            ),
            reading(
                Network {
                    profile: PRIVATE,
                    ..home
                },
                EXE,
                PORT,
                &[],
            ),
            reading(home, "new.exe", PORT, &[]),
            reading(home, EXE, PORT + 1, &[]),
            reading(
                home,
                EXE,
                PORT,
                &[Rule::unscoped("other.exe", true, PUBLIC)],
            ),
        ] {
            changed.keep_confirmation(&previous);
            assert!(changed.missing_permission());
        }
        assert!(reading(home, EXE, PORT, &[]).missing_permission());
    }

    /// The network card can sit behind an external Hyper-V switch. The switch
    /// then has the PC's address and the default route.
    #[test]
    fn a_home_address_on_a_virtual_switch_still_shows_its_code() {
        use crate::network::{automatic, classify, home_addresses_of, Adapter, Kind};
        let switch = classify(
            6,
            "Hyper-V Virtual Ethernet Adapter",
            "vEthernet (External)",
        );
        let card = |kind, name: &str, ip: [u8; 4]| Adapter {
            kind,
            name: name.into(),
            up: true,
            gateway: true,
            ipv4: vec![ip.into()],
        };
        let cards = [
            card(switch, "vEthernet (External)", [192, 168, 12, 42]),
            card(Kind::Ethernet, "Ethernet 2", [192, 168, 13, 43]),
        ];
        let via = cards[0].ipv4[0];
        let shown = automatic(&cards, Some(via.into())).unwrap();
        let profiles = [on(PRIVATE), on(PUBLIC)];
        let links = [(1, PRIVATE), (2, PUBLIC)].map(|(id, profile)| Network {
            adapter: id,
            network: id,
            profile,
        });
        let ids = [Some(1), Some(2)];
        let rules = [Rule::unscoped(EXE, true, PRIVATE), prompt_block(PUBLIC)];
        for (route, first) in [(Some(via.into()), via), (None, shown)] {
            let map = networks(&profiles, Some(shown), &cards, &ids, &links, route);
            let mut reading = report(&profiles, &rules);
            let network = map.shown.unwrap();
            let exe = Path::new(EXE);
            reading.proof = Some(StreamProof::new(
                shown, network, exe, PORT, &profiles, &rules,
            ));
            reading.map_routes(&map);
            assert_eq!(reading.blocks_pairing(), route.is_none());
            let mut others = home_addresses_of(&cards);
            let address = reading.pairing_address(SocketAddrV4::new(shown, PORT), &mut others);
            assert_eq!(*address.ip(), first);
        }
    }

    #[test]
    fn pairing_uses_a_working_route_before_a_definite_block_only() {
        use crate::network::{automatic, Adapter, Kind};
        let adapter = |kind, ip: [u8; 4]| Adapter {
            kind,
            name: String::new(),
            up: true,
            gateway: true,
            ipv4: vec![ip.into()],
        };
        let cards = [
            adapter(Kind::Vpn, [100, 64, 1, 2]),
            adapter(Kind::Ethernet, [192, 168, 1, 2]),
            adapter(Kind::Wifi, [10, 0, 0, 2]),
        ];
        let [vpn, home, wifi] = cards.each_ref().map(|card| card.ipv4[0]);
        assert_eq!(automatic(&cards, Some(vpn.into())), Some(home));
        let shown = SocketAddrV4::new(home, PORT);
        let profiles = [on(PUBLIC), on(PRIVATE)];
        let links = [PRIVATE, PUBLIC, PRIVATE]
            .into_iter()
            .enumerate()
            .map(|(i, profile)| Network {
                adapter: i as u128,
                network: i as u128,
                profile,
            })
            .collect::<Vec<_>>();
        for (count, expected) in [(2, vpn), (3, wifi)] {
            let map = networks(
                &profiles,
                Some(home),
                &cards[..count],
                &[Some(0), Some(1), Some(2)],
                &links,
                Some(vpn.into()),
            );
            assert!(map.lan);
            let rules = [Rule::unscoped(EXE, true, PRIVATE), prompt_block(PUBLIC)];
            for (n, first) in [(1, home), (2, expected)] {
                let mut reading = report(&profiles, &rules[..n]);
                reading.proof = Some(StreamProof::new(
                    home,
                    map.shown.unwrap(),
                    Path::new(EXE),
                    PORT,
                    &profiles,
                    &rules[..n],
                ));
                reading.map_routes(&map);
                assert!(!reading.blocks_pairing());
                let manual = reading
                    .clone()
                    .for_listener(&crate::network::ListenOn::Adapter("Ethernet".into()));
                assert_eq!(manual.blocks_pairing(), n == 2);
                let mut extras = crate::network::home_addresses_of(&cards[..count]);
                assert_eq!(
                    reading.pairing_address(shown, &mut extras),
                    SocketAddrV4::new(first, PORT)
                );
                assert_eq!(extras.contains(&home), n == 1);
                assert!(extras.contains(&first));
            }
        }
    }

    #[test]
    fn only_an_unambiguous_network_selects_a_profile() {
        let home = Network {
            adapter: 1,
            network: 10,
            profile: PUBLIC,
        };
        let vpn = Network {
            adapter: 2,
            network: 20,
            profile: PRIVATE,
        };
        for (ids, links, expected) in [
            (vec![Some(1)], vec![home, vpn], Some(home)),
            (vec![Some(2)], vec![home, vpn], Some(vpn)),
            (vec![Some(1), Some(2)], vec![home, vpn], None),
            (vec![Some(1)], vec![vpn], None),
            (
                vec![Some(1)],
                vec![home, Network { adapter: 1, ..vpn }],
                None,
            ),
            (vec![None], vec![home], None),
            (
                vec![Some(1)],
                vec![Network {
                    profile: DOMAIN,
                    ..home
                }],
                None,
            ),
        ] {
            let mut profiles = vec![on(PRIVATE), on(PUBLIC)];
            let selected = select_network(&profiles, &ids, &links);
            assert_eq!(selected, expected);
            if let Some(net) = selected {
                profiles.retain(|p| p.bit == net.profile);
            }
            let permission = Rule::unscoped(EXE, true, PRIVATE);
            let result = report(&profiles, &[permission]);
            assert_eq!(result.missing_permission(), expected != Some(vpn));
            if expected.is_none() {
                assert_eq!(profiles.len(), 2);
            }
        }
    }

    #[test]
    fn discovery_can_be_blocked_while_streaming_is_allowed() {
        let exe = Path::new(r"C:\Current\Host.exe");
        let profiles = [on(PUBLIC)];
        let allow = Rule::unscoped(&exe.to_string_lossy(), true, PUBLIC);
        let mut block = Rule::unscoped(&exe.to_string_lossy(), false, PUBLIC);
        block.local_ports = Some("5353".into());
        let rules = [allow, block];
        assert!(discovery_blocked(&profiles, &rules, exe));
        assert_eq!(
            judge(&profiles, &rules, exe, 2345, true, env).verdict(),
            "allowed"
        );
        assert!(!discovery_blocked(&[on(PRIVATE)], &rules, exe));
        assert!(!discovery_blocked(&profiles, &[], exe));
    }

    #[test]
    fn the_installer_rule_allows_on_every_network() {
        for bit in [DOMAIN, PRIVATE, PUBLIC] {
            let report = report(&[on(bit)], &[installer_rule()]);
            assert_eq!(report.profiles, [(bit, Verdict::Allowed)]);
            assert_eq!(report.verdict(), "allowed");
            assert_eq!(report.certain_block(), None);
        }
    }

    #[test]
    fn a_dismissed_prompt_is_certain_on_the_only_network() {
        let report = report(&[on(PUBLIC)], &[installer_rule(), prompt_block(PUBLIC)]);
        assert_eq!(report.profiles, [(PUBLIC, Verdict::Blocked)]);
        assert_eq!(report.verdict(), "blocked");
        assert_eq!(
            report.certain_block(),
            Some(CertainBlock::Rule {
                all_blocked: vec![]
            })
        );
        // Another network, the same rules: nothing blocks there.
        let private =
            super::tests::report(&[on(PRIVATE)], &[installer_rule(), prompt_block(PUBLIC)]);
        assert_eq!(private.profiles, [(PRIVATE, Verdict::Allowed)]);
    }

    /// Ethernet on a private network, Wi-Fi on a public one: which an iPad
    /// uses isn't known, so the block is logged per network, not shown.
    #[test]
    fn a_block_on_one_of_two_networks_is_logged_not_certain() {
        let report = report(
            &[on(PRIVATE), on(PUBLIC)],
            &[installer_rule(), prompt_block(PUBLIC)],
        );
        assert_eq!(
            report.profiles,
            [(PRIVATE, Verdict::Allowed), (PUBLIC, Verdict::Blocked)]
        );
        assert_eq!(report.verdict(), "partly_blocked");
        assert_eq!(report.certain_block(), None);
        // Blocked on both: certain again.
        let both = super::tests::report(
            &[on(PRIVATE), on(PUBLIC)],
            &[installer_rule(), prompt_block(PRIVATE | PUBLIC)],
        );
        assert!(both.certain_block().is_some());
    }

    #[test]
    fn blocking_all_incoming_connections_beats_every_rule() {
        let shields = Profile {
            block_all_inbound: true,
            ..on(PUBLIC)
        };
        let alone = report(&[shields], &[installer_rule()]);
        assert_eq!(alone.profiles, [(PUBLIC, Verdict::BlocksAll)]);
        assert_eq!(
            alone.certain_block(),
            Some(CertainBlock::AllIncoming(vec!["public"]))
        );
        // A private network that lets iPads in: not certain.
        let mixed = report(&[on(PRIVATE), shields], &[installer_rule()]);
        assert_eq!(mixed.certain_block(), None);
        // Both networks blocked, one by a rule and one by blocking all.
        let both = report(&[on(PRIVATE), shields], &[prompt_block(PRIVATE)]);
        assert_eq!(
            both.certain_block(),
            Some(CertainBlock::Rule {
                all_blocked: vec!["public"]
            })
        );
    }

    #[test]
    fn a_block_for_another_port_does_not_count() {
        for ports in ["443", "1-1024,9877", "RPC", "9000-9875"] {
            let rule = Rule {
                local_ports: Some(ports.into()),
                ..prompt_block(PUBLIC)
            };
            let report = report(&[on(PUBLIC)], &[installer_rule(), rule]);
            assert_eq!(report.profiles, [(PUBLIC, Verdict::Allowed)], "{ports}");
            assert_eq!((report.block_rules, report.scoped_block_rules), (0, 0));
        }
        for ports in ["*", "", "9876", "53, 9000-9999"] {
            let rule = Rule {
                local_ports: Some(ports.into()),
                ..prompt_block(PUBLIC)
            };
            assert_eq!(
                verdicts(&[on(PUBLIC)], &[rule]),
                [Verdict::Blocked],
                "{ports}"
            );
        }
        // The port the stream really listens on decides.
        let rule = Rule {
            local_ports: Some("19876".into()),
            ..prompt_block(PUBLIC)
        };
        let moved = judge(
            &[on(PUBLIC)],
            &[rule],
            &PathBuf::from(EXE),
            19876,
            true,
            env,
        );
        assert_eq!(moved.profiles, [(PUBLIC, Verdict::Blocked)]);
    }

    #[test]
    fn a_scoped_block_is_logged_not_certain() {
        let scoped = [
            Rule {
                remote_addresses: Some("203.0.113.0/24".into()),
                ..prompt_block(PUBLIC)
            },
            Rule {
                remote_addresses: Some("LocalSubnet".into()),
                ..prompt_block(PUBLIC)
            },
            Rule {
                local_addresses: Some("10.0.0.5".into()),
                ..prompt_block(PUBLIC)
            },
            Rule {
                remote_ports: Some("5000".into()),
                ..prompt_block(PUBLIC)
            },
            Rule {
                interface_types: Some("RemoteAccess".into()),
                ..prompt_block(PUBLIC)
            },
            Rule {
                interfaces: Some(true),
                ..prompt_block(PUBLIC)
            },
            Rule {
                service: Some("SomeService".into()),
                ..prompt_block(PUBLIC)
            },
        ];
        for rule in scoped {
            let report = report(&[on(PUBLIC)], &[installer_rule(), rule.clone()]);
            assert_eq!(report.profiles, [(PUBLIC, Verdict::Allowed)], "{rule:?}");
            assert_eq!((report.block_rules, report.scoped_block_rules), (0, 1));
            assert_eq!(report.certain_block(), None);
            assert!(report.summary().contains("scoped_block_rules=1"));
        }
        let all_types = Rule {
            interface_types: Some("All".into()),
            ..prompt_block(PUBLIC)
        };
        assert_eq!(verdicts(&[on(PUBLIC)], &[all_types]), [Verdict::Blocked]);
    }

    /// A rule for every program blocks the stream as surely as one for this
    /// exe, but Setup's delete by program can't remove it: it is logged and
    /// never shown.
    #[test]
    fn a_block_for_every_program_on_the_port_is_logged_not_shown() {
        let everyone = report(
            &[on(PUBLIC)],
            &[installer_rule(), Rule::unscoped("", false, PUBLIC)],
        );
        assert_eq!(everyone.profiles, [(PUBLIC, Verdict::BlockedForAllApps)]);
        assert_eq!(
            (everyone.block_rules, everyone.all_programs_block_rules),
            (0, 1)
        );
        assert_eq!(everyone.verdict(), "blocked");
        assert_eq!(everyone.certain_block(), None);
        assert!(everyone.summary().contains("public:blocked_all_programs"));
        // With this exe's own block as well: Setup would leave the other.
        let both = report(
            &[on(PUBLIC)],
            &[prompt_block(PUBLIC), Rule::unscoped("  ", false, PUBLIC)],
        );
        assert_eq!(both.profiles, [(PUBLIC, Verdict::BlockedForAllApps)]);
        assert_eq!(both.certain_block(), None);
        // Another port, or scoped: not a block, or only logged.
        let other_port = Rule {
            local_ports: Some("443".into()),
            ..Rule::unscoped("", false, PUBLIC)
        };
        let scoped = Rule {
            remote_addresses: Some("LocalSubnet".into()),
            ..Rule::unscoped("", false, PUBLIC)
        };
        let unsure = report(&[on(PUBLIC)], &[installer_rule(), other_port, scoped]);
        assert_eq!(unsure.profiles, [(PUBLIC, Verdict::Allowed)]);
        assert_eq!(
            (unsure.all_programs_block_rules, unsure.scoped_block_rules),
            (0, 1)
        );
        assert_eq!(unsure.certain_block(), None);
        // An Allow rule for every program lets the stream in too, unless it
        // is one of Windows' own, limited to a service or some addresses.
        let service_only = Rule {
            service: Some("Dnscache".into()),
            ..Rule::unscoped("", true, PRIVATE)
        };
        let windows_own = report(&[on(PRIVATE)], &[service_only]);
        assert_eq!(windows_own.profiles, [(PRIVATE, Verdict::NoRule)]);
        assert_eq!(windows_own.allow_rules, 0);
        let open = report(&[on(PRIVATE)], &[Rule::unscoped("", true, PRIVATE)]);
        assert_eq!(open.profiles, [(PRIVATE, Verdict::Allowed)]);
    }

    /// A rule as a fake COM object: every getter answers, except `broken`.
    struct Fake {
        rule: Rule,
        protocol: i32,
        broken: Option<&'static str>,
    }

    impl Fake {
        fn get<T>(&self, name: &str, value: T) -> Result<T, String> {
            if self.broken == Some(name) {
                Err(format!("{name} failed (0x80004005)"))
            } else {
                Ok(value)
            }
        }
    }

    impl RuleSource for Fake {
        fn inbound(&self) -> Result<bool, String> {
            self.get("direction", true)
        }
        fn allow(&self) -> Result<bool, String> {
            self.get("action", self.rule.allow)
        }
        fn enabled(&self) -> Result<bool, String> {
            self.get("enabled", self.rule.enabled)
        }
        fn protocol(&self) -> Result<i32, String> {
            self.get("protocol", self.protocol)
        }
        fn profiles(&self) -> Result<i32, String> {
            self.get("profiles", self.rule.profiles as i32)
        }
        fn text(&self, field: Field) -> Result<String, String> {
            let (name, value) = match field {
                Field::Program => ("program", &self.rule.program),
                Field::LocalPorts => ("local_ports", &self.rule.local_ports),
                Field::RemotePorts => ("remote_ports", &self.rule.remote_ports),
                Field::LocalAddresses => ("local_addresses", &self.rule.local_addresses),
                Field::RemoteAddresses => ("remote_addresses", &self.rule.remote_addresses),
                Field::InterfaceTypes => ("interface_types", &self.rule.interface_types),
                Field::Service => ("service", &self.rule.service),
                Field::Package => ("package", &self.rule.package),
                Field::LocalUserOwner => ("local_user_owner", &self.rule.local_user_owner),
                Field::LocalUsers => ("local_users", &self.rule.local_users),
                Field::RemoteUsers => ("remote_users", &self.rule.remote_users),
                Field::RemoteMachines => ("remote_machines", &self.rule.remote_machines),
            };
            self.get(name, value.clone().unwrap_or_default())
        }
        fn interfaces_listed(&self) -> Result<bool, String> {
            self.get("interfaces", self.rule.interfaces.unwrap_or(false))
        }
        fn secure_flags(&self) -> Result<i32, String> {
            self.get("secure_flags", self.rule.secure_flags.unwrap_or(0))
        }
    }

    fn fake(rule: Rule, broken: Option<&'static str>) -> Fake {
        Fake {
            rule,
            protocol: 17,
            broken,
        }
    }

    /// A scope field that can't be read is unknown, never "any": the rule
    /// is logged and can't make a block certain.
    #[test]
    fn a_scope_that_could_not_be_read_never_makes_a_block_certain() {
        for block in [prompt_block(PUBLIC), Rule::unscoped("", false, PUBLIC)] {
            let read = rule_from(&fake(block.clone(), None)).unwrap().unwrap();
            assert_eq!(read, block);
            // Read whole, it blocks (this exe's rule or every program's).
            assert!(report(&[on(PUBLIC)], &[read]).profiles[0].1.blocks());
            for broken in [
                "program",
                "local_ports",
                "remote_ports",
                "local_addresses",
                "remote_addresses",
                "interface_types",
                "interfaces",
                "service",
                "package",
                "local_user_owner",
                "local_users",
                "remote_users",
                "remote_machines",
                "secure_flags",
            ] {
                let read = rule_from(&fake(block.clone(), Some(broken)))
                    .unwrap()
                    .unwrap();
                let judged = report(&[on(PUBLIC)], &[installer_rule(), read]);
                assert_eq!(judged.profiles, [(PUBLIC, Verdict::Allowed)], "{broken}");
                assert_eq!(
                    (
                        judged.block_rules,
                        judged.all_programs_block_rules,
                        judged.scoped_block_rules
                    ),
                    (0, 0, 1),
                    "{broken}"
                );
                assert_eq!(judged.certain_block(), None, "{broken}");
            }
        }
        // Unknown ports on another program's rule: not ours, not counted.
        let other = rule_from(&fake(
            Rule::unscoped(r"C:\Tools\Other.exe", false, PUBLIC),
            Some("local_ports"),
        ))
        .unwrap()
        .unwrap();
        assert_eq!(report(&[on(PUBLIC)], &[other]).scoped_block_rules, 0);
    }

    /// INetFwRule3's restrictions limit whose traffic a rule is for: a
    /// package-only rule for every program is not a block on this exe. Each
    /// one, set or unread, makes a rule scoped.
    #[test]
    fn a_rule_limited_to_a_package_user_or_machine_is_never_certain() {
        type Set = fn(&mut Rule);
        let limits: [(&str, Set); 6] = [
            ("package", |r| r.package = Some("S-1-15-2-1".into())),
            ("local_user_owner", |r| {
                r.local_user_owner = Some("S-1-5-21-1".into())
            }),
            ("local_users", |r| {
                r.local_users = Some("O:LSD:(A;;CC;;;S-1-5-21-1)".into())
            }),
            ("remote_users", |r| {
                r.remote_users = Some("O:LSD:(A;;CC;;;S-1-5-21-2)".into())
            }),
            ("remote_machines", |r| {
                r.remote_machines = Some("O:LSD:(A;;CC;;;S-1-5-21-3)".into())
            }),
            ("secure_flags", |r| r.secure_flags = Some(1)),
        ];
        for program in [EXE.to_lowercase(), String::new()] {
            for (name, set) in limits {
                let mut limited = Rule::unscoped(&program, false, PUBLIC);
                set(&mut limited);
                let read = rule_from(&fake(limited, None)).unwrap().unwrap();
                let judged = report(&[on(PUBLIC)], &[installer_rule(), read]);
                assert_eq!(
                    judged.profiles,
                    [(PUBLIC, Verdict::Allowed)],
                    "{name} {program:?}"
                );
                assert_eq!(judged.scoped_block_rules, 1, "{name}");
                assert_eq!(judged.certain_block(), None, "{name}");
            }
        }
        // Empty restrictions and no IPsec: the prompt's rule as Windows
        // stores it stays a certain block.
        let plain = rule_from(&fake(prompt_block(PUBLIC), None))
            .unwrap()
            .unwrap();
        assert!(report(&[on(PUBLIC)], &[plain]).certain_block().is_some());
    }

    /// An Allow rule asking for IPsec may override Block rules for
    /// authenticated traffic. Whatever blocks, the verdict is uncertain and
    /// nothing is shown; it is logged as bypass_rules.
    #[test]
    fn an_allow_rule_that_may_bypass_blocks_makes_any_block_uncertain() {
        let secure = |program: &str, flags: Option<i32>| Rule {
            secure_flags: flags,
            ..Rule::unscoped(program, true, 0x7fff_ffff)
        };
        let shields = Profile {
            block_all_inbound: true,
            ..on(PUBLIC)
        };
        for bypass in [
            secure(EXE, Some(2)),
            secure("", Some(4)),
            secure(&EXE.to_lowercase(), None),
        ] {
            for (profiles, rules) in [
                (vec![on(PUBLIC)], vec![prompt_block(PUBLIC), bypass.clone()]),
                (vec![shields], vec![bypass.clone()]),
            ] {
                let judged = report(&profiles, &rules);
                assert_eq!(judged.bypass_rules, 1, "{bypass:?}");
                assert_eq!(judged.verdict(), "uncertain");
                assert_eq!(judged.certain_block(), None);
                assert!(judged.summary().contains("bypass_rules=1 "));
            }
        }
        // Not ours, disabled, or a Block rule: no bypass.
        let others = [
            secure(r"C:\Tools\Other.exe", Some(2)),
            Rule {
                enabled: false,
                ..secure(EXE, Some(2))
            },
            Rule {
                allow: false,
                remote_addresses: Some("10.0.0.0/8".into()),
                ..secure(EXE, Some(2))
            },
        ];
        for other in others {
            let judged = report(&[on(PUBLIC)], &[prompt_block(PUBLIC), other.clone()]);
            assert_eq!(judged.bypass_rules, 0, "{other:?}");
            assert!(judged.certain_block().is_some(), "{other:?}");
        }
        // Nothing blocks: a bypass rule alone changes nothing.
        let open = report(&[on(PUBLIC)], &[secure(EXE, Some(2))]);
        assert_eq!(open.verdict(), "allowed");
    }

    /// The fields the verdict can't do without fail the whole reading,
    /// which clears what the home page shows.
    #[test]
    fn a_failed_action_or_profile_read_fails_the_reading() {
        for broken in ["direction", "action", "enabled", "protocol", "profiles"] {
            let failed = rule_from(&fake(prompt_block(PUBLIC), Some(broken)));
            assert!(failed.is_err(), "{broken}");
        }
        let any_protocol = Fake {
            protocol: 256,
            ..fake(prompt_block(PUBLIC), None)
        };
        assert!(rule_from(&any_protocol).unwrap().unwrap().udp);
        let tcp = Fake {
            protocol: 6,
            ..fake(prompt_block(PUBLIC), None)
        };
        assert!(!rule_from(&tcp).unwrap().unwrap().udp);
    }

    #[test]
    fn without_a_home_network_address_no_block_is_certain() {
        let report = judge(
            &[on(PUBLIC)],
            &[prompt_block(PUBLIC)],
            &PathBuf::from(EXE),
            PORT,
            false,
            env,
        );
        assert_eq!(report.verdict(), "blocked");
        assert_eq!(report.certain_block(), None);
    }

    #[test]
    fn rules_that_do_not_apply_are_not_counted() {
        let tcp = Rule {
            udp: false,
            ..prompt_block(PUBLIC)
        };
        let disabled = Rule {
            enabled: false,
            ..prompt_block(PUBLIC)
        };
        let other_exe = Rule::unscoped(r"C:\Tools\EternalMonitor-host.exe", false, PUBLIC);
        let report = report(
            &[on(PUBLIC)],
            &[
                installer_rule(),
                tcp,
                disabled,
                other_exe,
                prompt_block(PRIVATE),
            ],
        );
        assert_eq!((report.allow_rules, report.block_rules), (1, 0));
        assert_eq!(report.profiles, [(PUBLIC, Verdict::Allowed)]);
    }

    #[test]
    fn no_rule_and_firewall_off_are_told_apart() {
        assert_eq!(report(&[on(PRIVATE)], &[]).verdict(), "no_rule");
        let off = Profile {
            on: false,
            ..on(PRIVATE)
        };
        let report_off = report(&[off], &[prompt_block(PRIVATE)]);
        assert_eq!(report_off.verdict(), "off");
        assert_eq!(report_off.certain_block(), None);
        // A network whose firewall is off lets iPads in: not certain.
        let half = report(&[off, on(PUBLIC)], &[prompt_block(PUBLIC)]);
        assert_eq!(
            half.profiles,
            [(PRIVATE, Verdict::Off), (PUBLIC, Verdict::Blocked)]
        );
        assert_eq!(half.certain_block(), None);
    }

    #[test]
    fn a_rule_made_in_windows_security_matches_through_its_variables() {
        let ui_rule = Rule::unscoped(
            r"%ProgramFiles%\EternalMonitor\EternalMonitor-host.exe",
            true,
            0x7fff_ffff,
        );
        assert_eq!(verdicts(&[on(PRIVATE)], &[ui_rule]), [Verdict::Allowed]);
        assert!(same_program(
            "\"c:/program files/eternalmonitor/eternalmonitor-host.exe\"",
            Path::new(EXE),
            env
        ));
        assert!(same_program(EXE, Path::new(&format!(r"\\?\{EXE}")), env));
        assert!(!same_program("", Path::new(EXE), env));
    }

    #[test]
    fn expansion_refuses_unknown_names_and_keeps_unpaired_ones() {
        assert_eq!(expand_known(r"%nope%\a", env), None);
        assert_eq!(
            expand_known(r"%%\%ProgramFiles%\a%", env).as_deref(),
            Some(r"%%\C:\Program Files\a%")
        );
    }

    /// Machine values as Windows stores them: known folders and REG_SZ
    /// values as written, REG_EXPAND_SZ values naming others.
    fn stored(name: &str) -> Option<Stored> {
        let expand = |value: &str| Some(Stored::Expand(value.into()));
        match name.to_lowercase().as_str() {
            "systemdrive" => Some(Stored::Literal("C:".into())),
            "programfiles" => Some(Stored::Literal(r"C:\Program Files".into())),
            "emroot" => expand(r"%SystemDrive%\Apps"),
            "literal" => Some(Stored::Literal(r"C:\100%\%SystemDrive%".into())),
            "userish" => expand(r"%USERPROFILE%\Apps"),
            "loop_a" => expand(r"%loop_b%\a"),
            "loop_b" => expand(r"%LOOP_A%\b"),
            "self" => expand(r"%self%"),
            deep => {
                // deep0 is a folder; each deepN names deepN-1.
                let n: usize = deep.strip_prefix("deep")?.parse().ok()?;
                if n == 0 {
                    Some(Stored::Literal(r"C:\Deep".into()))
                } else {
                    expand(&format!(r"%deep{}%\{n}", n - 1))
                }
            }
        }
    }

    #[test]
    fn machine_values_naming_others_are_expanded_from_machine_values_only() {
        let value = |name| resolve(name, &stored);
        assert_eq!(value("EMROOT").as_deref(), Some(r"C:\Apps"));
        assert_eq!(value("ProgramFiles").as_deref(), Some(r"C:\Program Files"));
        // A REG_SZ value is never expanded, as Windows doesn't.
        assert_eq!(value("literal").as_deref(), Some(r"C:\100%\%SystemDrive%"));
        // A value only a user has, or no value at all.
        assert_eq!(value("userish"), None);
        assert_eq!(value("nope"), None);
        // Values naming each other, or themselves.
        assert_eq!(value("loop_a"), None);
        assert_eq!(value("self"), None);
        // Up to EXPAND_DEPTH nested values, and no deeper.
        let deepest = format!("deep{EXPAND_DEPTH}");
        assert_eq!(value(&deepest).as_deref(), Some(r"C:\Deep\1\2\3\4\5\6\7\8"));
        assert_eq!(value(&format!("deep{}", EXPAND_DEPTH + 1)), None);
    }

    /// Values that each name the next several times would grow fourfold a
    /// level: each name is looked up once, and the expansion stops at its
    /// size or reference limit.
    #[test]
    fn a_branching_expansion_stops_at_its_limits() {
        let branching = |name: &str| {
            // b0 is a folder; each bN names bN-1 four times.
            let n: usize = name.strip_prefix('b')?.parse().ok()?;
            Some(if n == 0 {
                Stored::Literal("x".repeat(20))
            } else {
                Stored::Expand(format!("%b{0}%", n - 1).repeat(4))
            })
        };
        let lookups = std::cell::Cell::new(0);
        let counted = |name: &str| {
            lookups.set(lookups.get() + 1);
            branching(name)
        };
        // 4^8 × 20 bytes, 1.3 MB.
        assert_eq!(resolve(&format!("b{EXPAND_DEPTH}"), &counted), None);
        assert!(lookups.get() <= EXPAND_DEPTH + 1, "{}", lookups.get());
        // 4^4 × 20 bytes is within the limits.
        assert_eq!(
            resolve("b4", &branching).map(|value| value.len()),
            Some(4usize.pow(4) * 20)
        );
        // One value naming another too many times.
        let wide = |name: &str| match name {
            "wide" => Some(Stored::Expand("%leaf%".repeat(MAX_REFERENCES))),
            "leaf" => Some(Stored::Literal("a".into())),
            _ => None,
        };
        assert_eq!(resolve("wide", &wide), None);
        let within = |name: &str| match name {
            "wide" => Some(Stored::Expand("%leaf%".repeat(MAX_REFERENCES - 1))),
            _ => wide(name),
        };
        assert_eq!(
            resolve("wide", &within).map(|value| value.len()),
            Some(MAX_REFERENCES - 1)
        );
        // Past the size limit, nothing more is looked up.
        let after = std::cell::Cell::new(false);
        let big = |name: &str| match name {
            "both" => Some(Stored::Expand("%big%%after%".into())),
            "big" => Some(Stored::Literal("x".repeat(MAX_EXPANDED + 1))),
            _ => {
                after.set(true);
                Some(Stored::Literal(String::new()))
            }
        };
        assert_eq!(resolve("both", &big), None);
        assert!(!after.get());
        // Text after the last name counts too.
        let tail = |name: &str| match name {
            "tail" => Some(Stored::Expand("%full%x".into())),
            "full" => Some(Stored::Literal("x".repeat(MAX_EXPANDED))),
            _ => None,
        };
        assert_eq!(
            resolve("full", &tail).map(|value| value.len()),
            Some(MAX_EXPANDED)
        );
        assert_eq!(resolve("tail", &tail), None);
    }

    /// A Block rule whose path names a machine value that names another
    /// (`EMROOT=%SystemDrive%\Apps`) is this exe's block. One whose path
    /// can't be resolved but has this exe's file name may be: never
    /// "allowed", and never certain.
    #[test]
    fn a_block_through_nested_machine_values_counts_and_an_unresolved_one_is_uncertain() {
        let exe = r"C:\Apps\EternalMonitor\EternalMonitor-host.exe";
        let allow = Rule::unscoped(exe, true, 0x7fff_ffff);
        let nested = Rule::unscoped(
            r"%EMROOT%\EternalMonitor\EternalMonitor-host.exe",
            false,
            PUBLIC,
        );
        let judged = |rules: &[Rule]| {
            judge(&[on(PUBLIC)], rules, Path::new(exe), PORT, true, |name| {
                resolve(name, &stored)
            })
        };
        let blocked = judged(&[allow.clone(), nested]);
        assert_eq!(blocked.profiles, [(PUBLIC, Verdict::Blocked)]);
        assert!(blocked.certain_block().is_some());

        let unresolved = Rule::unscoped(
            r"%USERISH%\EternalMonitor\EternalMonitor-host.exe",
            false,
            PUBLIC,
        );
        let unsure = judged(&[allow.clone(), unresolved]);
        assert_eq!(unsure.profiles, [(PUBLIC, Verdict::Uncertain)]);
        assert_eq!(unsure.verdict(), "uncertain");
        assert_eq!(unsure.certain_block(), None);
        assert_eq!(unsure.scoped_block_rules, 1);

        // Another file name is another program's rule.
        let other = Rule::unscoped(r"%USERISH%\Other\other.exe", false, PUBLIC);
        assert_eq!(
            judged(&[allow, other]).profiles,
            [(PUBLIC, Verdict::Allowed)]
        );
    }

    /// A read that fails drops the last reading, so a block that is gone
    /// can't stay on the home page.
    #[test]
    fn a_failed_read_clears_the_last_reading() {
        let blocked = report(&[on(PUBLIC)], &[prompt_block(PUBLIC)]);
        observe(Instant::now(), Ok(blocked.clone()));
        assert_eq!(latest(), Some(blocked.clone()));
        observe(Instant::now(), Err("RPC server unavailable".into()));
        assert!(LATEST.lock().failed);
        assert_eq!(latest(), None);
        observe(Instant::now(), Err("again".into()));
        assert_eq!(latest(), None);
        observe(Instant::now(), Ok(blocked.clone()));
        assert!(!LATEST.lock().failed);
        assert_eq!(latest(), Some(blocked));
    }

    /// `key=value` or `key="value with spaces"` from a netsh command line.
    fn netsh_arg(params: &str, key: &str) -> Option<String> {
        let mut rest = params;
        while let Some(start) = rest.find(&format!(" {key}=")) {
            let value = &rest[start + key.len() + 2..];
            if let Some(quoted) = value.strip_prefix('"') {
                return quoted.split('"').next().map(str::to_string);
            }
            let value = value.split(' ').next().unwrap_or_default();
            if !value.is_empty() {
                return Some(value.to_string());
            }
            rest = &rest[start + 1..];
        }
        None
    }

    /// What the firewall holds after Setup runs the netsh lines of its
    /// [Run] section, in order, into `app`. Every rule here is inbound.
    fn after_setup(mut rules: Vec<(String, Rule)>, app: &str) -> Vec<Rule> {
        let iss = include_str!("../../installer/EternalMonitor.iss");
        let run = iss
            .split("\n[Run]")
            .nth(1)
            .and_then(|section| section.split("\n[").next())
            .expect("EternalMonitor.iss has a [Run] section");
        for line in run.lines().filter(|line| line.contains(r"\netsh.exe")) {
            let params = line
                .split("Parameters: \"")
                .nth(1)
                .and_then(|rest| rest.split("\"; ").next())
                .expect("a netsh line has Parameters")
                .replace("\"\"", "\"")
                .replace("{app}", app);
            let arg = |key| netsh_arg(&params, key);
            let name = arg("name").expect("a netsh rule line names its rule");
            if params.starts_with("advfirewall firewall delete rule ") {
                match arg("program") {
                    Some(program) if name == "all" => {
                        assert_ne!(arg("dir").as_deref(), Some("out"));
                        rules.retain(|(_, rule)| {
                            !rule
                                .program
                                .as_deref()
                                .is_some_and(|ours| same_program(ours, Path::new(&program), env))
                        });
                    }
                    _ => rules.retain(|(named, _)| *named != name),
                }
            } else if params.starts_with("advfirewall firewall add rule ") {
                assert_eq!(arg("dir").as_deref(), Some("in"), "{params}");
                let profiles = arg("profile").unwrap_or_default();
                let bits = [("domain", DOMAIN), ("private", PRIVATE), ("public", PUBLIC)];
                rules.push((
                    name,
                    Rule {
                        enabled: arg("enable").as_deref() != Some("no"),
                        udp: arg("protocol").as_deref() == Some("UDP"),
                        ..Rule::unscoped(
                            &arg("program").unwrap_or_default(),
                            arg("action").as_deref() == Some("allow"),
                            bits.iter()
                                .filter(|(word, _)| profiles.split(',').any(|p| p == *word))
                                .map(|(_, bit)| bit)
                                .sum(),
                        )
                    },
                ));
            } else {
                panic!("unexpected netsh line in [Run]: {params}");
            }
        }
        rules.into_iter().map(|(_, rule)| rule).collect()
    }

    #[test]
    fn running_setup_again_removes_a_dismissed_prompts_block() {
        let app = r"C:\Program Files\EternalMonitor";
        let other = Rule::unscoped(r"C:\Tools\Other.exe", false, PUBLIC);
        let before = vec![
            ("EternalMonitor Host UDP".to_string(), installer_rule()),
            (
                format!("UDP Query User{{0-1-2-3-4}}{}", EXE.to_lowercase()),
                prompt_block(PRIVATE | PUBLIC),
            ),
            ("Other".to_string(), other.clone()),
        ];
        let rules: Vec<Rule> = before.iter().map(|(_, rule)| rule.clone()).collect();
        assert_eq!(verdicts(&[on(PUBLIC)], &rules), [Verdict::Blocked]);

        let after = after_setup(before, app);
        assert_eq!(
            verdicts(&[on(PUBLIC)], &after),
            [Verdict::Allowed],
            "{after:?}"
        );
        assert_eq!(verdicts(&[on(PRIVATE)], &after), [Verdict::Allowed]);
        assert!(
            after.contains(&other),
            "Setup removed another program's rule"
        );
        // A first install: nothing to remove, the Allow rule still comes.
        assert_eq!(
            verdicts(&[on(DOMAIN)], &after_setup(Vec::new(), app)),
            [Verdict::Allowed]
        );
    }

    /// After "Fix it", the policy is read again at once, not at the next
    /// minute's check.
    #[test]
    fn a_recheck_wakes_the_watch_at_once() {
        let started = std::time::Instant::now();
        let waiting = std::thread::spawn(|| wait_for_recheck(Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(50));
        recheck_now();
        waiting.join().unwrap();
        // A read going on when one is asked for doesn't answer the request.
        begin_read();
        let asked = recheck_now();
        wait_for_recheck(Duration::from_secs(30));
        begin_read();
        assert_eq!(BEGUN.load(std::sync::atomic::Ordering::Acquire), asked);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        // Used up: the next wait waits its time.
        let started = std::time::Instant::now();
        wait_for_recheck(Duration::from_millis(100));
        assert!(started.elapsed() >= Duration::from_millis(100));
    }

    #[test]
    fn the_log_line_names_no_path_or_rule() {
        let scoped = Rule {
            remote_addresses: Some("192.168.1.0/24".into()),
            ..prompt_block(PRIVATE)
        };
        let report = report(
            &[on(PRIVATE), on(PUBLIC)],
            &[installer_rule(), prompt_block(PUBLIC), scoped],
        );
        assert_eq!(
            report.summary(),
            "Windows Firewall: profiles=[private:allowed public:blocked] allow_rules=1 \
             block_rules=1 all_programs_block_rules=0 scoped_block_rules=1 bypass_rules=0 lan=true verdict=partly_blocked"
        );
        let line = format!("2026-11-05T12:00:00.000000Z  WARN {}", report.summary());
        assert_eq!(crate::telemetry::uploaded(&line), line);
    }
}
