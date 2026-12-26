//! One log record of how Windows sees the displays when the second screen
//! did not appear, written before the Disable task removes the virtual
//! display. It goes into the session log, so "Copy logs" and the support
//! diagnostics carry it.
//!
//! It holds graphics card names and IDs, display path numbers and flags,
//! and a few settings. Monitor device paths are read only to tell which
//! paths belong to the virtual display and are never written, and nothing
//! names the machine or the user. The record is bounded in size.

use crate::vdd_device::DeviceState;

const MAX_LINE: usize = 1800;
const MAX_ADAPTERS: usize = 8;
const MAX_TARGETS: usize = 16;
const MAX_NAME: usize = 48;

/// The virtual display's monitor reports the driver's EDID ID in its path.
const VDD_MONITOR: &str = "MTT1337";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    Driver,
    Other,
    Unknown,
}

/// A target on the active desktop and the GDI source DXGI opens for it.
#[cfg(any(windows, test, debug_assertions))]
#[derive(Clone)]
pub(crate) struct ActivePath {
    pub source: String,
    pub owner: Owner,
    pub position: Option<(i32, i32)>,
}

#[cfg(windows)]
pub(crate) use windows_impl::{active_paths, virtual_layout};

/// Missing data is local to this target. A copied desktop belongs to
/// neither output alone, even if Windows reports two different sources.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn source_owner(paths: Option<&[ActivePath]>, name: &str) -> Owner {
    let paths = paths.unwrap_or_default();
    let Some(target) = paths.iter().find(|p| p.source.eq_ignore_ascii_case(name)) else {
        return Owner::Unknown;
    };
    if paths.iter().any(|p| {
        !std::ptr::eq(p, target)
            && (p.source.eq_ignore_ascii_case(name)
                || (target.position.is_some() && p.position == target.position))
    }) {
        return Owner::Other;
    }
    if target.owner == Owner::Driver && matches!(target.position, None | Some((0, 0))) {
        return Owner::Unknown;
    }
    target.owner
}

/// Only writes require proof. A GDI name can change hands during sizing.
#[cfg(any(windows, test))]
pub(crate) fn virtual_source(paths: Option<&[ActivePath]>, name: &str) -> bool {
    source_owner(paths, name) == Owner::Driver
}

/// A DXGI adapter.
#[derive(Debug, Clone)]
pub struct Adapter {
    pub luid: u64,
    pub description: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub driver: String,
    pub outputs: u32,
}

/// One display target from `QueryDisplayConfig(QDC_ALL_PATHS)`.
#[derive(Debug, Clone)]
pub struct Target {
    pub adapter: u64,
    pub id: u32,
    /// Source adapter and id, for an active path.
    pub source: Option<(u64, u32)>,
    pub available: bool,
    pub technology: i32,
    /// Only to tell the virtual display's monitor; never logged.
    pub monitor_path: String,
}

impl Target {
    fn is_vdd(&self) -> bool {
        is_vdd_monitor(&self.monitor_path)
    }
}

fn monitor_owner(path: &str) -> Owner {
    if path.is_empty() {
        return Owner::Unknown;
    }
    if path.to_ascii_uppercase().contains(VDD_MONITOR) {
        return Owner::Driver;
    }
    #[cfg(windows)]
    {
        // Cache the monitor interface, never the reusable GDI display number.
        // Bound the cache even on PCs with frequent docking changes.
        static SEEN: parking_lot::Mutex<Vec<(String, Owner)>> = parking_lot::Mutex::new(Vec::new());
        let mut seen = SEEN.lock();
        if let Some((_, owner)) = seen.iter().find(|(id, _)| id.eq_ignore_ascii_case(path)) {
            return *owner;
        }
        // A monitor that has just arrived may have no answer yet. Ask again.
        let owner = match crate::vdd_device::monitor_driver(path) {
            Some(true) => Owner::Driver,
            Some(false) => Owner::Other,
            None => return Owner::Unknown,
        };
        if seen.len() == 64 {
            seen.remove(0);
        }
        seen.push((path.to_owned(), owner));
        owner
    }
    #[cfg(not(windows))]
    Owner::Unknown
}

pub fn is_vdd_monitor(monitor_path: &str) -> bool {
    monitor_owner(monitor_path) == Owner::Driver
}

/// The adapters the driver can be pinned to, in DXGI order, without the
/// virtual display's own adapter. While the virtual display is on, DXGI
/// lists that adapter under the name of the card rendering it, which would
/// otherwise read as two cards with one name.
pub fn render_adapters(adapters: &[Adapter], targets: &[Target]) -> Vec<Adapter> {
    let vdd: Vec<u64> = targets
        .iter()
        .filter(|t| t.is_vdd())
        .flat_map(|t| std::iter::once(t.adapter).chain(t.source.map(|(adapter, _)| adapter)))
        .collect();
    adapters
        .iter()
        .filter(|a| !vdd.contains(&a.luid))
        .cloned()
        .collect()
}

/// The card the driver renders the virtual display on, as DXGI shows it:
/// the driver's own adapter is listed under that card's name. It is the
/// adapter holding the virtual display's path, or, before a monitor
/// arrives, the one adapter that was not there before the Enable
/// (`before`, by LUID). `None` when neither tells.
pub fn driver_render_card<'a>(
    adapters: &'a [Adapter],
    targets: &[Target],
    before: &[u64],
) -> Option<&'a str> {
    let on_path = targets
        .iter()
        .filter(|t| t.is_vdd())
        .flat_map(|t| std::iter::once(t.adapter).chain(t.source.map(|(adapter, _)| adapter)))
        .find_map(|luid| adapters.iter().find(|a| a.luid == luid));
    let new = || {
        let mut new = adapters.iter().filter(|a| !before.contains(&a.luid));
        match (new.next(), new.next()) {
            (Some(adapter), None) if !before.is_empty() => Some(adapter),
            _ => None,
        }
    };
    on_path.or_else(new).map(|a| a.description.as_str())
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    /// The device state, or why there is none.
    pub device: Result<DeviceState, &'static str>,
    pub power_source: &'static str,
    /// The graphics card the host asked the driver for, or why it asked for none.
    pub pin: Result<String, &'static str>,
    /// The card the driver renders on (`driver_render_card`).
    pub render: Option<String>,
    /// `HwSchMode`: 2 hardware-accelerated GPU scheduling on, 1 off.
    pub hags: Option<u32>,
    /// Whether the driver reads its settings from `C:\VirtualDisplayDriver`.
    pub default_settings_path: Option<bool>,
    pub adapters: Vec<Adapter>,
    pub targets: Vec<Target>,
}

/// Printable, without the separators this record uses, and short.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '|' | '[' | ']' | '='))
        .take(MAX_NAME)
        .collect::<String>()
        .trim()
        .to_string()
}

fn luid(value: u64) -> String {
    format!("{:x}", value)
}

/// The record's text, from data already read.
pub fn line(snapshot: &Snapshot) -> String {
    let mut out = match snapshot.device {
        Ok(device) => format!("device={device}"),
        Err(reason) => format!("device=unknown({})", clean(reason)),
    };
    match &snapshot.pin {
        Ok(name) => {
            let matched = snapshot
                .adapters
                .iter()
                .any(|a| crate::vdd_settings::same_card(&a.description, name));
            out += &format!(" pin=\"{}\" pin_matched={matched}", clean(name));
        }
        Err(reason) => out += &format!(" pin=none pin_reason=\"{}\"", clean(reason)),
    }
    match (&snapshot.render, &snapshot.pin) {
        (Some(card), Ok(pin)) => {
            let same = crate::vdd_settings::same_card(card, pin);
            out += &format!(" render=\"{}\" render_is_pin={same}", clean(card));
        }
        (Some(card), Err(_)) => out += &format!(" render=\"{}\"", clean(card)),
        (None, _) => out += " render=unknown",
    }
    out += match snapshot.hags {
        Some(2) => " hags=on",
        Some(1) => " hags=off",
        Some(_) => " hags=other",
        None => " hags=unset",
    };
    out += match snapshot.default_settings_path {
        Some(true) => " settings_path=default",
        Some(false) => " settings_path=other",
        None => " settings_path=unknown",
    };
    out += &format!(" power_source={}", snapshot.power_source);

    let adapters: Vec<String> = snapshot
        .adapters
        .iter()
        .take(MAX_ADAPTERS)
        .map(|a| {
            format!(
                "{} \"{}\" {:04x}:{:04x} driver={} outputs={}",
                luid(a.luid),
                clean(&a.description),
                a.vendor_id,
                a.device_id,
                clean(&a.driver),
                a.outputs
            )
        })
        .collect();
    out += &format!(" adapters=[{}", adapters.join(" | "));
    if snapshot.adapters.len() > MAX_ADAPTERS {
        out += &format!(" | +{} more", snapshot.adapters.len() - MAX_ADAPTERS);
    }
    out += "]";

    let targets: Vec<String> = snapshot
        .targets
        .iter()
        .take(MAX_TARGETS)
        .map(|t| {
            let vdd = t.is_vdd();
            let state = match t.source {
                Some((adapter, id)) => format!("active src={}/{id}", luid(adapter)),
                None if t.available => "inactive available".to_string(),
                None => "inactive unavailable".to_string(),
            };
            format!(
                "{state} tgt={}/{} tech={} vdd={}",
                luid(t.adapter),
                t.id,
                t.technology,
                if vdd { "yes" } else { "no" }
            )
        })
        .collect();
    out += &format!(" paths=[{}", targets.join(" | "));
    if snapshot.targets.len() > MAX_TARGETS {
        out += &format!(" | +{} more", snapshot.targets.len() - MAX_TARGETS);
    }
    out += "]";

    if out.len() > MAX_LINE {
        let mut end = MAX_LINE;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out += " ...";
    }
    out
}

/// Read the adapters, display paths and settings now. `before` holds the
/// adapters' LUIDs from before the Enable.
#[cfg(windows)]
pub fn collect(
    device: Result<DeviceState, &'static str>,
    pin: Result<String, &'static str>,
    before: &[u64],
) -> Snapshot {
    let settings_key = r"SOFTWARE\MikeTheTech\VirtualDisplayDriver";
    let path = crate::diagnostics::registry_string(settings_key, "VDDPATH");
    let (adapters, targets) = (adapters(), targets());
    Snapshot {
        device,
        power_source: crate::power::power_source(),
        pin,
        render: driver_render_card(&adapters, &targets, before).map(str::to_string),
        hags: crate::diagnostics::registry_dword(
            r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers",
            "HwSchMode",
        )
        .parse()
        .ok(),
        default_settings_path: (!path.starts_with("unavailable")).then(|| {
            path.trim_end_matches('\\')
                .eq_ignore_ascii_case(r"C:\VirtualDisplayDriver")
        }),
        adapters,
        targets,
    }
}

/// `driver_render_card` read now.
#[cfg(windows)]
pub fn render_card_now(before: &[u64]) -> Option<String> {
    driver_render_card(&adapters(), &targets(), before).map(str::to_string)
}

#[cfg(windows)]
pub use windows_impl::{
    adapters, display_config, monitor_name, monitor_path, targets, value as luid_value,
};

#[cfg(windows)]
mod windows_impl {
    use super::{Adapter, Target};
    use windows::core::Interface;
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_MODE_INFO,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ALL_PATHS, QUERY_DISPLAY_CONFIG_FLAGS,
    };
    use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID};
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIDevice, IDXGIFactory1};

    /// `DISPLAYCONFIG_PATH_ACTIVE`.
    const PATH_ACTIVE: u32 = 1;

    pub fn value(luid: LUID) -> u64 {
        ((luid.HighPart as u32 as u64) << 32) | luid.LowPart as u64
    }

    fn text(wide: &[u16]) -> String {
        String::from_utf16_lossy(&wide[..wide.iter().position(|&c| c == 0).unwrap_or(wide.len())])
    }

    pub fn adapters() -> Vec<Adapter> {
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
            return Vec::new();
        };
        (0..)
            .map_while(|index| unsafe { factory.EnumAdapters1(index) }.ok())
            .filter_map(|adapter| {
                let desc = unsafe { adapter.GetDesc1() }.ok()?;
                let driver = match unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) } {
                    Ok(version) => {
                        let v = version as u64;
                        format!(
                            "{}.{}.{}.{}",
                            v >> 48,
                            (v >> 32) & 0xffff,
                            (v >> 16) & 0xffff,
                            v & 0xffff
                        )
                    }
                    Err(_) => "unknown".to_string(),
                };
                let outputs = (0..)
                    .take_while(|&index| unsafe { adapter.EnumOutputs(index) }.is_ok())
                    .count() as u32;
                Some(Adapter {
                    luid: value(desc.AdapterLuid),
                    description: text(&desc.Description),
                    vendor_id: desc.VendorId,
                    device_id: desc.DeviceId,
                    driver,
                    outputs,
                })
            })
            .collect()
    }

    /// The paths and modes `QueryDisplayConfig` reports for `flags`: sized,
    /// then read, and read again if the configuration changed in between.
    pub fn display_config(
        flags: QUERY_DISPLAY_CONFIG_FLAGS,
    ) -> Option<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
        crate::gpu_preference::read_display_config(|| {
            use crate::gpu_preference::ConfigRead;
            let (mut paths, mut modes) = (0u32, 0u32);
            if unsafe { GetDisplayConfigBufferSizes(flags, &mut paths, &mut modes) }
                != ERROR_SUCCESS
            {
                return Err(ConfigRead::Failed);
            }
            let mut path_info = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
            let mut mode_info = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
            match unsafe {
                QueryDisplayConfig(
                    flags,
                    &mut paths,
                    path_info.as_mut_ptr(),
                    &mut modes,
                    mode_info.as_mut_ptr(),
                    None,
                )
            } {
                ERROR_SUCCESS => {
                    path_info.truncate(paths as usize);
                    mode_info.truncate(modes as usize);
                    Ok((path_info, mode_info))
                }
                ERROR_INSUFFICIENT_BUFFER => Err(ConfigRead::Changed),
                _ => Err(ConfigRead::Failed),
            }
        })
    }

    fn target_name(path: &DISPLAYCONFIG_PATH_INFO) -> Option<DISPLAYCONFIG_TARGET_DEVICE_NAME> {
        let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
        name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        name.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
        name.header.adapterId = path.targetInfo.adapterId;
        name.header.id = path.targetInfo.id;
        (unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } == 0).then_some(name)
    }

    /// The device path of the monitor on a path's target, or empty.
    pub fn monitor_path(path: &DISPLAYCONFIG_PATH_INFO) -> String {
        target_name(path).map_or_else(String::new, |name| text(&name.monitorDevicePath))
    }

    /// What the maker calls the monitor on a path's target, or empty, and
    /// whether it is a laptop's own screen.
    pub fn monitor_name(path: &DISPLAYCONFIG_PATH_INFO) -> (String, bool) {
        let built_in = [
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
        ];
        target_name(path).map_or_else(Default::default, |name| {
            (
                text(&name.monitorFriendlyDeviceName).trim().to_string(),
                built_in.contains(&name.outputTechnology),
            )
        })
    }

    pub(crate) fn active_paths() -> Option<Vec<super::ActivePath>> {
        let config = display_config(windows::Win32::Devices::Display::QDC_ONLY_ACTIVE_PATHS)?;
        Some(describe_paths(&config))
    }

    /// Reopening capture changes no settings. Check the same snapshot for
    /// a known different screen and for changes while waiting.
    pub(crate) fn virtual_layout(name: &str) -> Option<crate::vdd::extend::Config> {
        let config = display_config(windows::Win32::Devices::Display::QDC_ONLY_ACTIVE_PATHS)?;
        let paths = describe_paths(&config);
        (super::source_owner(Some(&paths), name) != super::Owner::Other).then_some(config)
    }

    fn describe_paths((paths, modes): &crate::vdd::extend::Config) -> Vec<super::ActivePath> {
        use windows::Win32::Devices::Display::DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
        paths
            .iter()
            .map(|path| {
                let monitor = monitor_path(path);
                // In the virtual-mode layout the low half is the clone group
                // and the high half is the source mode index.
                let raw = unsafe { path.sourceInfo.Anonymous.modeInfoIdx };
                let index = if path.flags
                    & windows::Win32::Graphics::Gdi::DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE
                    != 0
                {
                    raw >> 16
                } else {
                    raw
                };
                let position = modes
                    .get(index as usize)
                    .filter(|mode| {
                        mode.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
                            && mode.id == path.sourceInfo.id
                            && mode.adapterId == path.sourceInfo.adapterId
                    })
                    .map(|mode| {
                        let pos = unsafe { mode.Anonymous.sourceMode.position };
                        (pos.x, pos.y)
                    });
                super::ActivePath {
                    source: crate::gpu_preference::source_name(path).unwrap_or_default(),
                    owner: if path.targetInfo.targetAvailable.as_bool() {
                        super::monitor_owner(&monitor)
                    } else {
                        super::Owner::Unknown
                    },
                    position,
                }
            })
            .collect()
    }

    /// Every active path, then each available target no active path uses.
    pub fn targets() -> Vec<Target> {
        let Some((path_info, _)) = display_config(QDC_ALL_PATHS) else {
            return Vec::new();
        };
        let mut targets: Vec<Target> = Vec::new();
        let (active, inactive): (Vec<&DISPLAYCONFIG_PATH_INFO>, Vec<_>) = path_info
            .iter()
            .partition(|path| path.flags & PATH_ACTIVE != 0);
        for path in active {
            targets.push(Target {
                adapter: value(path.targetInfo.adapterId),
                id: path.targetInfo.id,
                source: Some((value(path.sourceInfo.adapterId), path.sourceInfo.id)),
                available: path.targetInfo.targetAvailable.as_bool(),
                technology: path.targetInfo.outputTechnology.0,
                monitor_path: monitor_path(path),
            });
        }
        for path in inactive {
            let (adapter, id) = (value(path.targetInfo.adapterId), path.targetInfo.id);
            if !path.targetInfo.targetAvailable.as_bool()
                || targets.iter().any(|t| t.adapter == adapter && t.id == id)
            {
                continue;
            }
            targets.push(Target {
                adapter,
                id,
                source: None,
                available: true,
                technology: path.targetInfo.outputTechnology.0,
                monitor_path: monitor_path(path),
            });
        }
        targets
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> Snapshot {
        Snapshot {
            device: Ok(DeviceState::NoMonitor),
            power_source: "battery",
            pin: Ok("Intel(R) Iris(R) Xe Graphics".into()),
            render: None,
            hags: Some(2),
            default_settings_path: Some(true),
            adapters: vec![
                Adapter {
                    luid: 0xd2c1,
                    description: "Intel(R) Iris(R) Xe Graphics".into(),
                    vendor_id: 0x8086,
                    device_id: 0x46a6,
                    driver: "32.0.101.7092".into(),
                    outputs: 1,
                },
                Adapter {
                    luid: 0x1_0000_e5f0,
                    description: "NVIDIA GeForce RTX 3050 Ti Laptop GPU".into(),
                    vendor_id: 0x10de,
                    device_id: 0x25a0,
                    driver: "32.0.16.1742".into(),
                    outputs: 0,
                },
            ],
            targets: vec![
                Target {
                    adapter: 0xd2c1,
                    id: 4352,
                    source: Some((0xd2c1, 0)),
                    available: true,
                    technology: i32::MIN,
                    monitor_path: r"\\?\DISPLAY#BOE0A1C#4&2b5bd9a1&0&UID8388688#{e6f07b5f}".into(),
                },
                Target {
                    adapter: 0x2_0000_0101,
                    id: 256,
                    source: None,
                    available: true,
                    technology: 5,
                    monitor_path: r"\\?\DISPLAY#MTT1337#1&28a6823a&3&UID256#{e6f07b5f}".into(),
                },
            ],
        }
    }

    #[test]
    fn unreadable_targets_do_not_hide_a_dock_or_block_the_picture() {
        use Owner::*;
        let path = |name: &str, owner, left| ActivePath {
            source: name.into(),
            owner,
            position: Some((left, 0)),
        };
        let mut paths = vec![
            path("panel", Unknown, 0),
            path("dock", Other, 1920),
            path("new", Unknown, -1920),
            path("tablet", Driver, 3840),
        ];
        assert_eq!(source_owner(Some(&paths), "DOCK"), Other);
        assert_eq!(source_owner(Some(&paths), "new"), Unknown);
        assert!(!virtual_source(Some(&paths), "new"));
        assert!(virtual_source(Some(&paths), "tablet"));
        paths[0].position = None;
        assert_eq!(source_owner(Some(&paths), "DOCK"), Other);
        for copy in [path("tablet", Unknown, 0), path("side", Other, 3840)] {
            paths[0] = copy;
            assert_eq!(source_owner(Some(&paths), "tablet"), Other);
        }
    }

    #[test]
    fn a_lost_path_query_cannot_authorize_a_mode_write_after_a_hotplug() {
        let dock = ActivePath {
            source: "new".into(),
            owner: Owner::Other,
            position: Some((1920, 0)),
        };
        let paths = [
            ActivePath {
                source: "panel".into(),
                owner: Owner::Other,
                position: Some((0, 0)),
            },
            dock,
        ];
        // A rejected rate is retried without its frequency and then
        // without its position. The second read can also fail.
        let mut attempts = [Some(paths.as_slice()), None].into_iter();
        assert!(!attempts.any(|read| virtual_source(read, "new")));
    }

    #[test]
    fn the_snapshot_is_one_line_with_each_part() {
        assert_eq!(
            line(&snapshot()),
            "device=no_monitor pin=\"Intel(R) Iris(R) Xe Graphics\" pin_matched=true render=unknown hags=on \
             settings_path=default power_source=battery adapters=[d2c1 \"Intel(R) Iris(R) Xe Graphics\" 8086:46a6 \
             driver=32.0.101.7092 outputs=1 | 10000e5f0 \"NVIDIA GeForce RTX 3050 Ti Laptop GPU\" \
             10de:25a0 driver=32.0.16.1742 outputs=0] paths=[active src=d2c1/0 tgt=d2c1/4352 \
             tech=-2147483648 vdd=no | inactive available tgt=200000101/256 tech=5 vdd=yes]"
        );
        let mut unpinned = snapshot();
        unpinned.pin = Err("two graphics cards have the same name");
        unpinned.hags = None;
        unpinned.adapters.truncate(1);
        let text = line(&unpinned);
        assert!(
            text.contains(" pin=none pin_reason=\"two graphics cards have the same name\""),
            "{text}"
        );
        assert!(text.contains(" hags=unset"));
        // An Enable that failed without a device state says why.
        let mut unknown = snapshot();
        unknown.device = Err("display tasks missing");
        assert!(
            line(&unknown).starts_with("device=unknown(display tasks missing) pin="),
            "{}",
            line(&unknown)
        );
        let mut unmatched = snapshot();
        unmatched.pin = Ok("Intel(R) UHD Graphics".into());
        assert!(line(&unmatched).contains("pin_matched=false"));
        // The driver compares names ignoring case.
        let mut cased = snapshot();
        cased.pin = Ok("intel(r) iris(r) xe graphics".into());
        cased.render = Some("Intel(R) Iris(R) Xe Graphics".into());
        let text = line(&cased);
        assert!(
            text.contains(
                "pin_matched=true render=\"Intel(R) Iris(R) Xe Graphics\" render_is_pin=true"
            ),
            "{text}"
        );
        let mut elsewhere = snapshot();
        elsewhere.render = Some("NVIDIA GeForce RTX 3050 Ti Laptop GPU".into());
        assert!(line(&elsewhere).contains("render_is_pin=false"));
        elsewhere.pin = Err("no adapter drives the main screen");
        assert!(
            line(&elsewhere).contains(" render=\"NVIDIA GeForce RTX 3050 Ti Laptop GPU\" hags=")
        );
    }

    /// The driver's own adapter carries the render card's name: found by
    /// the virtual display's path, or as the one adapter new since the
    /// Enable when no monitor has arrived.
    #[test]
    fn the_render_card_is_the_drivers_adapter() {
        let card = |luid, name: &str| Adapter {
            luid,
            description: name.into(),
            vendor_id: 0,
            device_id: 0,
            driver: String::new(),
            outputs: 0,
        };
        // mainpc with the driver named to its AMD iGPU.
        let adapters = [
            card(0x11e00, "NVIDIA GeForce RTX 5080"),
            card(0x13c3b, "AMD Radeon(TM) Graphics"),
            card(0x66f8f4a0, "AMD Radeon(TM) Graphics"),
        ];
        let mut vdd = snapshot().targets[1].clone();
        (vdd.adapter, vdd.source) = (0x66f8f4a0, None);
        let before = [0x11e00, 0x13c3b];
        assert_eq!(
            driver_render_card(&adapters, &[vdd.clone()], &[]),
            Some("AMD Radeon(TM) Graphics")
        );
        // No monitor yet, so no path: the adapter that is new.
        assert_eq!(
            driver_render_card(&adapters, &[], &before),
            Some("AMD Radeon(TM) Graphics")
        );
        // Nothing new, nothing known before, or more than one new: no telling.
        assert_eq!(driver_render_card(&adapters[..2], &[], &before), None);
        assert_eq!(driver_render_card(&adapters, &[], &[]), None);
        assert_eq!(driver_render_card(&adapters, &[], &[0x11e00]), None);
    }

    #[test]
    fn the_virtual_displays_own_adapter_is_not_a_second_card() {
        // mainpc with the virtual display on: DXGI lists its adapter under
        // the RTX 5080's name, and its path runs on that adapter.
        let card = |luid, name: &str| Adapter {
            luid,
            description: name.into(),
            vendor_id: 0,
            device_id: 0,
            driver: String::new(),
            outputs: 0,
        };
        let adapters = [
            card(0x11e00, "NVIDIA GeForce RTX 5080"),
            card(0x13c3b, "AMD Radeon(TM) Graphics"),
            card(0x66f8f4a0, "NVIDIA GeForce RTX 5080"),
        ];
        let mut vdd = snapshot().targets[1].clone();
        (vdd.adapter, vdd.source) = (0x66f8f4a0, Some((0x66f8f4a0, 0)));
        let monitor = Target {
            adapter: 0x11e00,
            source: Some((0x11e00, 0)),
            ..snapshot().targets[0].clone()
        };
        let cards = render_adapters(&adapters, &[monitor.clone(), vdd]);
        let names: Vec<&str> = cards.iter().map(|a| a.description.as_str()).collect();
        assert_eq!(
            names,
            ["NVIDIA GeForce RTX 5080", "AMD Radeon(TM) Graphics"]
        );
        assert_eq!(
            crate::vdd_settings::gpu_to_pin(Some("NVIDIA GeForce RTX 5080"), &cards),
            Ok("NVIDIA GeForce RTX 5080")
        );
        // Two cards with one name, neither known to drive a screen, still
        // are not pinned.
        let twins = render_adapters(&adapters, &[monitor]);
        assert!(crate::vdd_settings::gpu_to_pin(Some("NVIDIA GeForce RTX 5080"), &twins).is_err());
    }

    /// Prints the card the driver renders on while the virtual display is
    /// on: `cargo test -p eternal-host --lib native_render_card -- --ignored`
    #[cfg(windows)]
    #[test]
    #[ignore = "reads this PC's adapters and display paths"]
    fn native_render_card() {
        println!("render={:?}", render_card_now(&[]));
    }

    #[test]
    fn monitor_paths_and_odd_names_stay_out_and_the_line_is_bounded() {
        let mut odd = snapshot();
        odd.adapters[0].description =
            "Card \"one\"\n| [x]=y with a very long name that keeps going and going".into();
        let text = line(&odd);
        // Paths hold monitor serial-style instance IDs.
        for secret in ["UID256", "UID8388688", "BOE0A1C", "28a6823a", "#", "\\\\?"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        assert!(!text.contains('\n'));
        assert!(
            text.contains("\"Card one xy with a very long name that keeps goi\""),
            "{text}"
        );

        let mut many = snapshot();
        many.adapters = vec![many.adapters[1].clone(); 40];
        many.targets = vec![many.targets[1].clone(); 200];
        let text = line(&many);
        assert!(text.len() <= MAX_LINE + 4, "{}", text.len());
        assert!(text.contains("| +32 more]"), "{text}");
    }
}
