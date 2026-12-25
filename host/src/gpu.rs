use tracing::{info, warn};
use windows::core::Interface;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, DXGI_ERROR_NOT_FOUND,
};

use crate::encoder::amf::AmdCard;
use crate::encoder::{nvidia_adapters_listed, NvidiaAdapter};
use crate::stall::Call;

const VENDOR_NVIDIA: u32 = 0x10DE;
const VENDOR_AMD: u32 = 0x1002;
const VENDOR_INTEL: u32 = 0x8086;

/// Software adapter flag (DXGI_ADAPTER_FLAG_SOFTWARE = 2).
const FLAG_SOFTWARE: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Unknown,
}

impl GpuVendor {
    fn from_vendor_id(id: u32) -> Self {
        match id {
            VENDOR_NVIDIA => Self::Nvidia,
            VENDOR_AMD => Self::Amd,
            VENDOR_INTEL => Self::Intel,
            _ => Self::Unknown,
        }
    }
}

impl std::fmt::Display for GpuVendor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Nvidia => write!(f, "NVIDIA"),
            Self::Amd => write!(f, "AMD"),
            Self::Intel => write!(f, "Intel"),
            Self::Unknown => write!(f, "Unknown"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct GpuInfo {
    pub vendor: GpuVendor,
    pub name: String,
    pub adapter_index: u32,
    pub dedicated_vram_mb: u64,
    pub encoder_name: String,
    pub codec_display_name: String,
    /// Detection did not return within its limit: these are the software
    /// facts, and the processor encodes only because of that. A later
    /// pipeline takes [`take_late_detection`]'s facts if it has returned.
    pub detection_stalled: bool,
}

impl GpuInfo {
    /// Detect the best GPU via DXGI and resolve the preferred encoder.
    /// Falls back to software encoding if detection fails, or does not
    /// return within its limit ([`Call::GpuDetect`]), so a stuck driver
    /// cannot hold startup and the window.
    pub fn detect() -> Self {
        detect_within(
            crate::stall::lanes(),
            Call::GpuDetect.limits(),
            &FOUND,
            || detect_from_dxgi().map_err(|e| e.to_string()),
        )
    }

    pub fn software_fallback() -> Self {
        Self {
            vendor: GpuVendor::Unknown,
            name: "Software".to_string(),
            adapter_index: 0,
            dedicated_vram_mb: 0,
            encoder_name: "libx264".to_string(),
            codec_display_name: "H.264 (x264)".to_string(),
            detection_stalled: false,
        }
    }
}

/// The graphics card the last detection found, kept when it returns, also
/// after startup gave up on it.
static FOUND: parking_lot::Mutex<Option<GpuInfo>> = parking_lot::const_mutex(None);

/// What a startup detection that was given up on found once it returned:
/// None until then, or if it found no graphics card. Taken once.
pub fn take_late_detection() -> Option<GpuInfo> {
    FOUND.lock().take()
}

/// `detect`'s result, run on a thread of its own in `lanes` under `limits`.
/// What it finds is also kept in `found`, so a detection given up on still
/// leaves its facts for later pipelines when it returns. The stall guard
/// logs the one line for a timeout.
fn detect_within(
    lanes: &'static crate::stall::Lanes,
    limits: crate::stall::Limits,
    found: &'static parking_lot::Mutex<Option<GpuInfo>>,
    detect: impl FnOnce() -> Result<GpuInfo, String> + Send + 'static,
) -> GpuInfo {
    let detect = move || {
        let result = detect();
        *found.lock() = result.as_ref().ok().cloned();
        result
    };
    match crate::stall::run_on(lanes, Call::GpuDetect, limits, detect, || {}) {
        Ok(Ok(info)) => info,
        Ok(Err(e)) => {
            warn!(error = %e, "DXGI GPU detection failed, falling back to software encoding");
            GpuInfo::software_fallback()
        }
        Err(_) => GpuInfo {
            detection_stalled: true,
            ..GpuInfo::software_fallback()
        },
    }
}

/// Vendors of the hardware adapters present now. Read at each encoder
/// fallback rather than at launch, so a card connected since (an eGPU, a
/// dock) or a driver installed since comes first. None unless DXGI listed
/// and described every adapter.
pub fn vendors_present() -> Option<Vec<GpuVendor>> {
    let factory = match unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        Ok(factory) => factory,
        Err(error) => {
            info!(%error, "Could not list the graphics cards");
            return None;
        }
    };
    vendors_listed(|index| {
        let adapter = unsafe { factory.EnumAdapters1(index) }?;
        let desc = unsafe { adapter.GetDesc1() }?;
        Ok((desc.VendorId, desc.Flags))
    })
}

/// The vendors of the adapters `adapter` describes (vendor ID and flags) by
/// index until DXGI_ERROR_NOT_FOUND, without software adapters or repeats.
/// None on any other error: a list missing a card that is there would put
/// that card's encoder behind ones the PC may not have.
fn vendors_listed(
    mut adapter: impl FnMut(u32) -> windows::core::Result<(u32, u32)>,
) -> Option<Vec<GpuVendor>> {
    let mut vendors = Vec::new();
    for index in 0u32.. {
        match adapter(index) {
            Ok((vendor_id, flags)) => {
                let vendor = GpuVendor::from_vendor_id(vendor_id);
                if flags & FLAG_SOFTWARE == 0 && !vendors.contains(&vendor) {
                    vendors.push(vendor);
                }
            }
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
            Err(error) => {
                info!(adapter_index = index, %error, "Could not list every graphics card");
                return None;
            }
        }
    }
    Some(vendors)
}

/// Read the PCI device IDs and packed Windows driver versions of the hardware
/// NVIDIA adapters when NVENC refuses to open. An incomplete scan returns
/// an empty inventory.
pub(crate) fn nvidia_adapters() -> Vec<NvidiaAdapter> {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    nvidia_adapters_listed(
        |index| match unsafe { factory.EnumAdapters1(index) } {
            Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => Ok(None),
            result => result.map(Some),
        },
        |adapter| {
            let desc = unsafe { adapter.GetDesc1() }?;
            Ok((
                GpuVendor::from_vendor_id(desc.VendorId),
                desc.DeviceId,
                desc.Flags & FLAG_SOFTWARE != 0,
            ))
        },
        |adapter| {
            unsafe {
                adapter.CheckInterfaceSupport(&windows::Win32::Graphics::Dxgi::IDXGIDevice::IID)
            }
            .ok()
            .map(|version| version as u64)
        },
    )
}

fn detect_from_dxgi() -> Result<GpuInfo, Box<dyn std::error::Error>> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };

    let mut best: Option<(u32, String, GpuVendor, u64)> = None;
    let mut index = 0u32;

    loop {
        let adapter: IDXGIAdapter1 = match unsafe { factory.EnumAdapters1(index) } {
            Ok(a) => a,
            Err(_) => break,
        };

        let desc = unsafe { adapter.GetDesc1()? };

        // Skip software adapters (e.g. Microsoft Basic Render Driver)
        if desc.Flags & FLAG_SOFTWARE != 0 {
            index += 1;
            continue;
        }

        let name = String::from_utf16_lossy(
            &desc
                .Description
                .iter()
                .copied()
                .take_while(|&c| c != 0)
                .collect::<Vec<_>>(),
        );
        crate::telemetry::note_hardware(&name);
        let vendor = GpuVendor::from_vendor_id(desc.VendorId);
        let vram_mb = desc.DedicatedVideoMemory as u64 / (1024 * 1024);
        let driver_version = match unsafe {
            adapter.CheckInterfaceSupport(&windows::Win32::Graphics::Dxgi::IDXGIDevice::IID)
        } {
            Ok(version) => {
                let version = version as u64;
                format!(
                    "{}.{}.{}.{}",
                    version >> 48,
                    (version >> 32) & 0xffff,
                    (version >> 16) & 0xffff,
                    version & 0xffff
                )
            }
            Err(error) => format!("unavailable: {error}"),
        };

        info!(
            adapter_index = index,
            name = %name,
            vendor = %vendor,
            vram_mb,
            vendor_id = desc.VendorId,
            device_id = desc.DeviceId,
            subsystem_id = desc.SubSysId,
            revision = desc.Revision,
            shared_memory_mb = desc.SharedSystemMemory / (1024 * 1024),
            driver_version,
            "Found GPU adapter"
        );

        let is_better = best
            .as_ref()
            .is_none_or(|(_, _, _, best_vram)| vram_mb > *best_vram);
        if is_better {
            best = Some((index, name, vendor, vram_mb));
        }

        index += 1;
    }

    let (adapter_index, name, vendor, vram_mb) =
        best.ok_or("No non-software GPU adapters found via DXGI")?;

    let (encoder_name, codec_display_name) = resolve_encoder(vendor);

    Ok(GpuInfo {
        vendor,
        name,
        adapter_index,
        dedicated_vram_mb: vram_mb,
        encoder_name,
        codec_display_name,
        detection_stalled: false,
    })
}

/// The place in Windows' list of the NVIDIA card with the most memory, which
/// is the one detection would choose. None if none is listed.
pub(crate) fn nvidia_card() -> Option<u32> {
    let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok()?;
    largest_nvidia((0..).map_while(|index| {
        let desc = unsafe { factory.EnumAdapters1(index).ok()?.GetDesc1() }.ok()?;
        Some((desc.VendorId, desc.Flags, desc.DedicatedVideoMemory))
    }))
}

/// [`nvidia_card`] among cards given as vendor ID, flags and memory. The
/// first of equal ones, as in detection.
fn largest_nvidia(cards: impl Iterator<Item = (u32, u32, usize)>) -> Option<u32> {
    let mut best: Option<(u32, usize)> = None;
    for (index, (vendor, flags, memory)) in (0..).zip(cards) {
        if vendor == VENDOR_NVIDIA
            && flags & FLAG_SOFTWARE == 0
            && best.is_none_or(|(_, most)| memory > most)
        {
            best = Some((index, memory));
        }
    }
    best.map(|(index, _)| index)
}

/// The PC's AMD cards, the one with the most memory first.
pub(crate) fn amd_cards() -> Vec<AmdCard> {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    distinct_amd((0..).map_while(|index| {
        let desc = unsafe { factory.EnumAdapters1(index).ok()?.GetDesc1() }.ok()?;
        Some((
            desc.VendorId,
            desc.Flags,
            desc.DeviceId,
            desc.DedicatedVideoMemory,
        ))
    }))
}

/// [`amd_cards`] among cards given as vendor ID, flags, device ID and
/// memory. The second screen's own adapter is listed as the card it is drawn
/// on, so each model counts once, at its first place.
fn distinct_amd(cards: impl Iterator<Item = (u32, u32, u32, usize)>) -> Vec<AmdCard> {
    let mut found: Vec<(AmdCard, usize)> = Vec::new();
    for (index, (vendor, flags, device_id, memory)) in (0..).zip(cards) {
        if vendor == VENDOR_AMD
            && flags & FLAG_SOFTWARE == 0
            && found.iter().all(|(card, _)| card.device_id != device_id)
        {
            found.push((AmdCard { index, device_id }, memory));
        }
    }
    found.sort_by_key(|(_, memory)| std::cmp::Reverse(*memory));
    found.into_iter().map(|(card, _)| card).collect()
}

/// The names of the PC's graphics cards, as Windows lists them, without the
/// software renderer or repeats. Empty if DXGI can't be asked.
pub fn adapter_names() -> Vec<String> {
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    let mut index = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
        index += 1;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if desc.Flags & FLAG_SOFTWARE != 0 {
            continue;
        }
        let name = String::from_utf16_lossy(
            &desc
                .Description
                .iter()
                .copied()
                .take_while(|&c| c != 0)
                .collect::<Vec<_>>(),
        )
        .trim()
        .to_string();
        crate::telemetry::note_hardware(&name);
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Walk a vendor-preferred fallback chain and return the first encoder
/// that is compiled into the linked FFmpeg build.
fn resolve_encoder(vendor: GpuVendor) -> (String, String) {
    let chain: &[(&str, &str)] = match vendor {
        GpuVendor::Nvidia => &[
            ("h264_nvenc", "H.264 (NVENC)"),
            ("h264_amf", "H.264 (AMF)"),
            ("h264_qsv", "H.264 (QSV)"),
            ("libx264", "H.264 (x264)"),
        ],
        GpuVendor::Amd => &[
            ("h264_amf", "H.264 (AMF)"),
            ("h264_nvenc", "H.264 (NVENC)"),
            ("h264_qsv", "H.264 (QSV)"),
            ("libx264", "H.264 (x264)"),
        ],
        GpuVendor::Intel => &[
            ("h264_qsv", "H.264 (QSV)"),
            ("h264_nvenc", "H.264 (NVENC)"),
            ("h264_amf", "H.264 (AMF)"),
            ("libx264", "H.264 (x264)"),
        ],
        GpuVendor::Unknown => &[
            ("h264_nvenc", "H.264 (NVENC)"),
            ("h264_amf", "H.264 (AMF)"),
            ("h264_qsv", "H.264 (QSV)"),
            ("libx264", "H.264 (x264)"),
        ],
    };

    for (name, display_name) in chain {
        if ffmpeg_next::encoder::find_by_name(name).is_some() {
            info!(encoder = name, codec = display_name, "Selected encoder");
            return (name.to_string(), display_name.to_string());
        }
        info!(encoder = name, "Encoder not available, trying next");
    }

    warn!("No hardware or software encoder found in FFmpeg — defaulting to libx264");
    ("libx264".to_string(), "H.264 (x264)".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::E_FAIL;
    use windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED;

    #[test]
    fn nvenc_opens_on_the_nvidia_card_with_the_most_memory() {
        const GB: usize = 1 << 30;
        let intel = (VENDOR_INTEL, 0, GB / 8);
        let amd = (VENDOR_AMD, 0, 16 * GB);
        let nvidia = |memory| (VENDOR_NVIDIA, 0, memory);
        let software = (VENDOR_NVIDIA, FLAG_SOFTWARE, 64 * GB);
        let chosen = |cards: &[_]| largest_nvidia(cards.iter().copied());
        assert_eq!(chosen(&[intel, amd]), None);
        assert_eq!(chosen(&[intel, amd, nvidia(8 * GB)]), Some(2));
        assert_eq!(
            chosen(&[nvidia(4 * GB), software, nvidia(8 * GB), nvidia(8 * GB)]),
            Some(2)
        );
    }

    #[test]
    fn a_second_screen_is_no_second_amd_card() {
        const GB: usize = 1 << 30;
        let ryzen = (VENDOR_AMD, 0, 0x1681, GB / 2);
        let radeon = (VENDOR_AMD, 0, 0x7480, 8 * GB);
        let nvidia = (VENDOR_NVIDIA, 0, 0x2c02, 16 * GB);
        let software = (VENDOR_AMD, FLAG_SOFTWARE, 0x8c, 0);
        let places = |cards: &[_]| -> Vec<u32> {
            let cards = distinct_amd(cards.iter().copied());
            cards.iter().map(|card| card.index).collect()
        };
        // The one with the most memory comes first.
        assert_eq!(places(&[ryzen, radeon, ryzen, software]), [1, 0]);
        assert_eq!(places(&[radeon, radeon, nvidia]), [0]);
        assert!(places(&[nvidia, software]).is_empty());
    }

    /// `vendors_listed` over these adapters (vendor ID and flags, or the
    /// error describing it gave), then DXGI_ERROR_NOT_FOUND.
    fn listed(adapters: &[windows::core::Result<(u32, u32)>]) -> Option<Vec<GpuVendor>> {
        vendors_listed(|index| match adapters.get(index as usize) {
            Some(adapter) => adapter.clone(),
            None => Err(DXGI_ERROR_NOT_FOUND.into()),
        })
    }

    /// A 300 ms limit, for a detection that hangs.
    const HELD: crate::stall::Limits = crate::stall::Limits {
        warn: std::time::Duration::from_millis(100),
        limit: std::time::Duration::from_millis(300),
    };

    /// Limits a detection that returns at once never comes near, however
    /// slowly the machine runs.
    const ROOMY: crate::stall::Limits = crate::stall::Limits {
        warn: std::time::Duration::from_secs(1),
        limit: std::time::Duration::from_secs(30),
    };

    /// `detect_within` over `detect` in lanes and a slot of its own, under
    /// `limits`: what it found, how long it took, what it logged, the lanes
    /// and the slot.
    fn detect_held(
        limits: crate::stall::Limits,
        detect: impl FnOnce() -> Result<GpuInfo, String> + Send + 'static,
    ) -> (
        GpuInfo,
        std::time::Duration,
        String,
        &'static crate::stall::Lanes,
        &'static parking_lot::Mutex<Option<GpuInfo>>,
    ) {
        use std::sync::Arc;
        let lanes: &'static crate::stall::Lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
        let found: &'static parking_lot::Mutex<Option<GpuInfo>> =
            Box::leak(Box::new(parking_lot::Mutex::new(None)));
        let out = Arc::new(parking_lot::Mutex::new(Vec::<u8>::new()));
        struct Sink(Arc<parking_lot::Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let writer = Arc::clone(&out);
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || Sink(Arc::clone(&writer)))
            .finish();
        crate::logging::prepare_log_capture();
        let started = std::time::Instant::now();
        let info = tracing::subscriber::with_default(subscriber, || {
            detect_within(lanes, limits, found, detect)
        });
        let took = started.elapsed();
        let text = String::from_utf8(out.lock().clone()).unwrap();
        (info, took, text, lanes, found)
    }

    fn found(name: &str) -> GpuInfo {
        GpuInfo {
            vendor: GpuVendor::Nvidia,
            name: name.to_string(),
            encoder_name: "h264_nvenc".to_string(),
            codec_display_name: "H.264 (NVENC)".to_string(),
            ..GpuInfo::software_fallback()
        }
    }

    #[test]
    fn a_stuck_detection_starts_at_its_limit_and_leaves_its_late_facts() {
        // The detector waits on a driver that does not return until the
        // test lets it.
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (started, detecting) = std::sync::mpsc::channel::<()>();
        let (info, took, text, lanes, slot) = detect_held(HELD, move || {
            let _ = started.send(());
            let _ = held.recv();
            Ok(found("late"))
        });
        // The software facts at the limit, marked as a stall so the
        // processor's encoding is explained.
        assert_eq!(info.name, "Software");
        assert_eq!(info.encoder_name, "libx264");
        assert_eq!(info.vendor, GpuVendor::Unknown);
        assert!(info.detection_stalled);
        // Never before the limit; that it returned at all while the detector
        // still blocks shows it did not wait for it.
        assert!(took >= HELD.limit, "{took:?}");
        // One WARN, saying detection timed out and after how long.
        let warns: Vec<_> = text.lines().filter(|l| l.contains("WARN")).collect();
        assert_eq!(warns.len(), 1, "{text}");
        assert!(warns[0].contains("stall=gpu_detect after_ms="), "{text}");
        assert!(warns[0].contains("limit_ms=300"), "{text}");
        // Until it returns, the lane holds it and nothing was found.
        assert_eq!(lanes.abandoned(Call::GpuDetect), 1);
        assert!(slot.lock().is_none());
        detecting.recv().unwrap();
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while lanes.abandoned(Call::GpuDetect) != 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "the lane did not free"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // What it found once it returned is there for later pipelines.
        let late = slot.lock().take().expect("the late facts were not kept");
        assert_eq!(
            (late.name.as_str(), late.encoder_name.as_str()),
            ("late", "h264_nvenc")
        );
        assert!(!late.detection_stalled);
    }

    #[test]
    fn a_detection_that_returns_in_time_keeps_its_facts() {
        let (info, _, text, _, _) = detect_held(ROOMY, || Ok(found("RTX")));
        assert_eq!(
            (info.name.as_str(), info.encoder_name.as_str()),
            ("RTX", "h264_nvenc")
        );
        assert!(!info.detection_stalled);
        assert!(!text.contains("WARN"), "{text}");
        // A failed one falls back with its own line, as before, and is not
        // a stall: no notice blames a driver that answered.
        let (info, _, text, _, slot) = detect_held(ROOMY, || Err("no adapters".to_string()));
        assert_eq!(info.encoder_name, "libx264");
        assert!(!info.detection_stalled);
        assert!(slot.lock().is_none());
        assert!(text.contains("DXGI GPU detection failed"), "{text}");
        assert!(!text.contains("stall="), "{text}");
    }

    #[test]
    fn every_adapter_is_listed_or_there_is_no_list() {
        use GpuVendor::{Amd, Intel, Nvidia, Unknown};
        // RTX + Radeon iGPU, the basic render driver skipped, repeats once.
        assert_eq!(
            listed(&[
                Ok((VENDOR_NVIDIA, 0)),
                Ok((VENDOR_AMD, 0)),
                Ok((VENDOR_NVIDIA, 0)),
                Ok((0x1414, FLAG_SOFTWARE)),
            ]),
            Some(vec![Nvidia, Amd])
        );
        assert_eq!(listed(&[]), Some(vec![]));
        // NVIDIA described, then Intel's description failed: no list, not
        // [NVIDIA].
        assert_eq!(listed(&[Ok((VENDOR_NVIDIA, 0)), Err(E_FAIL.into())]), None);
        // The adapter list itself failed after one adapter.
        assert_eq!(
            listed(&[Ok((VENDOR_INTEL, 0)), Err(DXGI_ERROR_DEVICE_REMOVED.into())]),
            None
        );
        // A vendor ID with no encoder here is listed as unknown.
        assert_eq!(
            listed(&[Ok((0x1414, 0)), Ok((VENDOR_INTEL, 0))]),
            Some(vec![Unknown, Intel])
        );
    }
}
