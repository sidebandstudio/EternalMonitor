//! Read-only wake information for a paired device. A query can take
//! seconds. Run one at a time, away from the session and the renderer.
use std::net::Ipv4Addr;

use crate::transport::{link::PeerId, session::Session};
use eternal_wire::v2::control::{ControlMessage, Wake};

/// Check and encode under the same session lock. The normal send path
/// seals control datagrams with this session id or drops them if it ended.
pub(crate) fn packet(session: &mut Session, cards: &[Wake]) -> Option<(PeerId, Vec<u8>)> {
    if !session.requested_wake() {
        return None;
    }
    let peer = session.peer()?;
    let remote = peer.addr.and_then(|address| match address.ip() {
        std::net::IpAddr::V4(ip) => Some(ip),
        _ => None,
    });
    let facts = best(cards, peer.local_ip, remote);
    session.encode_for_client(&ControlMessage::Wake(facts))
}

fn best(cards: &[Wake], local: Option<Ipv4Addr>, remote: Option<Ipv4Addr>) -> Wake {
    cards
        .iter()
        .copied()
        .max_by_key(|card| {
            let ip = Ipv4Addr::from(card.ipv4);
            let mask = u32::MAX << (32 - card.prefix);
            let nearby = remote.is_some_and(|peer| (u32::from(peer) ^ u32::from(ip)) & mask == 0);
            (nearby, Some(ip) == local, card.armed && card.sleep)
        })
        .unwrap_or_default()
}

fn card(line: &str, s3: bool) -> Option<Wake> {
    let mut fields = line.split_ascii_whitespace();
    let ip: Ipv4Addr = fields.next()?.parse().ok()?;
    let prefix: u8 = fields.next()?.parse().ok()?;
    let mac: [u8; 6] = fields
        .next()?
        .split('-')
        .map(|b| u8::from_str_radix(b, 16).ok())
        .collect::<Option<Vec<_>>>()?
        .try_into()
        .ok()?;
    if !ip.is_private() || !(1..=30).contains(&prefix) || mac == [0; 6] || mac[0] & 1 != 0 {
        return None;
    }
    let armed = fields.next()? == "1";
    let supported = fields.next()? == "1";
    Some(Wake {
        armed,
        sleep: s3 && supported,
        prefix,
        ipv4: ip.octets(),
        mac,
    })
}

#[cfg(windows)]
#[derive(Default)]
struct Cache {
    read: Option<(std::time::Instant, Vec<Wake>)>,
    busy: bool,
    generation: u64,
}

/// Reading starts PowerShell, which a slow PC feels while it streams.
/// A network change or a wake reads again sooner ([`invalidate`]).
#[cfg(windows)]
const READ_AGAIN: std::time::Duration = std::time::Duration::from_secs(30 * 60);

#[cfg(windows)]
static CACHE: std::sync::LazyLock<parking_lot::Mutex<Cache>> =
    std::sync::LazyLock::new(Default::default);

#[cfg(windows)]
pub(crate) fn invalidate() {
    let mut cache = CACHE.lock();
    cache.generation = cache.generation.wrapping_add(1);
    cache.read = None;
}

#[cfg(windows)]
pub(crate) fn current(shared: &crate::control::SharedControl) -> Option<(PeerId, Vec<u8>)> {
    use std::time::Instant;
    if !shared.session.lock().requested_wake() {
        return None;
    }
    let (refresh, cards) = {
        let mut cache = CACHE.lock();
        let refresh = !cache.busy
            && cache
                .read
                .as_ref()
                .is_none_or(|(at, _)| at.elapsed() >= READ_AGAIN);
        cache.busy |= refresh;
        (
            refresh.then_some(cache.generation),
            cache.read.as_ref().map(|(_, cards)| cards.clone()),
        )
    };
    if let Some(generation) = refresh {
        let started = std::thread::Builder::new()
            .name("wake-information".into())
            .spawn(move || {
                let cards = read().unwrap_or_default();
                let mut cache = CACHE.lock();
                if cache.generation == generation {
                    cache.read = Some((Instant::now(), cards));
                }
                cache.busy = false;
            });
        if started.is_err() {
            CACHE.lock().busy = false;
        }
    }
    let cards = cards?;
    packet(&mut shared.session.lock(), &cards)
}

#[cfg(windows)]
fn read() -> Option<Vec<Wake>> {
    use std::os::windows::{ffi::OsStringExt, process::CommandExt};
    use std::process::{Command, Stdio};
    use windows::Win32::System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES};
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut capabilities = SYSTEM_POWER_CAPABILITIES::default();
    let s3 = unsafe { GetPwrCapabilities(&mut capabilities) }.as_bool()
        && capabilities.SystemS3.as_bool()
        && !capabilities.AoAc.as_bool();
    let mut path = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(Some(&mut path)) } as usize;
    if n == 0 || n >= path.len() {
        return None;
    }
    let system = std::path::PathBuf::from(std::ffi::OsString::from_wide(&path[..n]));
    let mut child = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"))
        // No window, and below normal priority: the stream goes first.
        .creation_flags(0x0800_0000 | 0x4000)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("wake.ps1"),
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed().as_secs() < 10 => {
                std::thread::sleep(std::time::Duration::from_millis(50))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| card(line, s3))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_matches_the_devices_network_and_requires_both_permissions() {
        let line = "192.168.1.2 24 02-11-22-33-44-55 1 1";
        let yes = card(line, true).unwrap();
        assert!(yes.armed && yes.sleep);
        assert!(!card(line, false).unwrap().sleep);
        let no = card("10.0.0.1 24 02-11-22-33-44-66 0 1", true).unwrap();
        assert!(!no.armed);
        assert_eq!(best(&[yes, no], None, Some(Ipv4Addr::new(10, 0, 0, 4))), no);
        assert_eq!(best(&[], None, None), Wake::default());
        for invalid in [
            "192.168.1.2 40 02-11-22-33-44-55 1 1",
            "192.168.1.2 24 FF-FF-FF-FF-FF-FF 1 1",
            "192.168.1.2 24 00-00-00-00-00-00 1 1",
            "127.0.0.1 24 02-11-22-33-44-55 1 1",
        ] {
            assert!(card(invalid, true).is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "reads the PC's physical adapters and power capabilities"]
    fn native_wake_reading() {
        let cards = read().expect("adapter query");
        println!(
            "Physical addresses read: {}, armed: {}, sleep supported: {}",
            cards.len(),
            cards.iter().filter(|c| c.armed).count(),
            cards.iter().filter(|c| c.sleep).count()
        );
        assert!(!cards.is_empty());
    }
}
