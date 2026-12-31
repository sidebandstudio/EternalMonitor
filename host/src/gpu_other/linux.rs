//! Probe kernel metadata only. A render node says where to try a codec.
//! The actual open decides whether the installed driver can encode.
use super::{GpuInfo, GpuVendor};
use std::{
    fs,
    path::Path,
    sync::{LazyLock, OnceLock},
};

/// A renderD number can change on reboot, or belong to another GPU once
/// a dock is unplugged. Only resolve a saved choice against kernel data.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pci {
    vendor: u32,
    device: u32,
    slot: String,
}

impl Pci {
    fn read(dir: &Path) -> Option<Self> {
        let number = |key| u32::from_str_radix(read(dir, key)?.strip_prefix("0x")?, 16).ok();
        let slot = read(dir, "uevent")?
            .lines()
            .find_map(|s| s.strip_prefix("PCI_SLOT_NAME="))?
            .to_owned();
        Some(Self {
            vendor: number("vendor")?,
            device: number("device")?,
            slot,
        })
    }

    fn key(&self) -> String {
        format!("{:04x}:{:04x}@{}", self.vendor, self.device, self.slot)
    }
}

struct Card {
    pci: Option<Pci>,
    vendor: GpuVendor,
    name: String,
    render: Option<String>,
    memory_mb: u64,
}

fn read(dir: &Path, file: &str) -> Option<String> {
    let value = fs::read_to_string(dir.join(file)).ok()?;
    Some(value.trim().to_string()).filter(|s| !s.is_empty())
}

fn cards(sys: &Path, dev: &Path) -> Vec<Card> {
    let mut cards = Vec::new();
    for node in fs::read_dir(sys).into_iter().flatten().flatten() {
        let name = node.file_name();
        let Some(name) = name.to_str().filter(|n| {
            n.strip_prefix("renderD")
                .is_some_and(|i| i.parse::<u32>().is_ok())
        }) else {
            continue;
        };
        let path = dev.join("dri").join(name);
        if !path.exists() {
            continue;
        }
        let device = node.path().join("device");
        let vendor = match read(&device, "vendor").as_deref() {
            Some("0x10de") => GpuVendor::Nvidia,
            Some("0x1002") => GpuVendor::Amd,
            Some("0x8086") => GpuVendor::Intel,
            _ => GpuVendor::Unknown,
        };
        let model = read(&device, "product_name")
            .or_else(|| read(&device, "device"))
            .unwrap_or_else(|| name.to_string());
        let memory_mb = read(&device, "mem_info_vram_total")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
            / 1_048_576;
        cards.push(Card {
            pci: Pci::read(&device),
            vendor,
            name: format!("{vendor} {model}"),
            render: Some(path.to_string_lossy().into_owned()),
            memory_mb,
        });
    }
    cards.sort_by(|a, b| a.render.cmp(&b.render));
    // The proprietary NVIDIA driver may be present without modesetting.
    // WSL exposes the device through DXG and a separate userspace driver.
    if !cards.iter().any(|c| c.vendor == GpuVendor::Nvidia)
        && (dev.join("nvidia0").exists()
            || (dev.join("dxg").exists()
                && Path::new("/usr/lib/wsl/lib/libnvidia-encode.so.1").exists()))
    {
        cards.push(Card {
            pci: None,
            vendor: GpuVendor::Nvidia,
            name: "NVIDIA".to_owned(),
            render: None,
            memory_mb: 0,
        });
    }
    cards
}

static CARDS: LazyLock<Vec<Card>> =
    LazyLock::new(|| cards(Path::new("/sys/class/drm"), Path::new("/dev")));

static SELECTED: OnceLock<&'static Card> = OnceLock::new();

fn resolve<'a>(cards: &'a [Card], id: &str) -> Option<&'a Card> {
    cards
        .iter()
        .find(|card| card.pci.as_ref().is_some_and(|p| p.key() == id))
}

pub(super) fn select(id: &str) {
    if let Some(card) = resolve(&CARDS, id) {
        let _ = SELECTED.set(card);
    }
}

pub(crate) fn pci_cards() -> Vec<(u32, u32)> {
    CARDS
        .iter()
        .filter_map(|c| c.pci.as_ref().map(|p| (p.vendor, p.device)))
        .collect()
}

pub(crate) fn selected_pci() -> Option<(u32, u32)> {
    let pci = SELECTED.get()?.pci.as_ref()?;
    Some((pci.vendor, pci.device))
}

pub(crate) fn choices() -> Vec<(String, String)> {
    CARDS
        .iter()
        .filter_map(|card| {
            let pci = card.pci.as_ref()?;
            let label = if CARDS.iter().filter(|c| c.name == card.name).count() > 1 {
                format!("{} ({})", card.name, pci.slot)
            } else {
                card.name.clone()
            };
            Some((pci.key(), label))
        })
        .collect()
}

pub(super) fn vendors() -> Option<Vec<GpuVendor>> {
    (!CARDS.is_empty()).then(|| CARDS.iter().map(|c| c.vendor).collect())
}

pub(super) fn names() -> Vec<String> {
    CARDS.iter().map(|c| c.name.clone()).collect()
}

fn vaapi(cards: &[Card]) -> Option<&Card> {
    cards
        .iter()
        .filter(|c| c.render.is_some())
        .min_by_key(|c| match c.vendor {
            GpuVendor::Amd => 0,
            GpuVendor::Intel => 1,
            GpuVendor::Unknown => 2,
            GpuVendor::Nvidia => 3,
        })
        .filter(|c| c.vendor != GpuVendor::Nvidia)
}

pub(crate) fn va_device() -> Option<&'static str> {
    selected_va()?.render.as_deref()
}

fn selected_va() -> Option<&'static Card> {
    SELECTED
        .get()
        .and_then(|card| vaapi(std::slice::from_ref(*card)))
        .or_else(|| vaapi(&CARDS))
}

pub(crate) fn va_vendor() -> Option<GpuVendor> {
    selected_va()
        .filter(|_| ffmpeg_next::encoder::find_by_name("h264_vaapi").is_some())
        .map(|card| card.vendor)
}

fn card_for<'a>(cards: &'a [Card], name: &str) -> Option<&'a Card> {
    let vendor = match name {
        "h264_nvenc" => GpuVendor::Nvidia,
        "h264_qsv" => GpuVendor::Intel,
        "h264_amf" => GpuVendor::Amd,
        "h264_vaapi" => return vaapi(cards),
        _ => return None,
    };
    cards.iter().find(|card| card.vendor == vendor)
}

pub(crate) fn offered(name: &str) -> bool {
    name.is_empty()
        || (name == "libx264" || card_for(&CARDS, name).is_some())
            && ffmpeg_next::encoder::find_by_name(name).is_some()
}

fn preferred(cards: &[Card], encoder: impl Fn(&str) -> bool) -> Option<GpuInfo> {
    for (name, label) in [
        ("h264_nvenc", "NVENC"),
        ("h264_qsv", "QSV"),
        ("h264_vaapi", "VA-API"),
        ("h264_amf", "AMF"),
    ] {
        let Some(card) = card_for(cards, name).filter(|_| encoder(name)) else {
            continue;
        };
        return Some(GpuInfo {
            vendor: card.vendor,
            name: card.name.clone(),
            dedicated_vram_mb: card.memory_mb,
            adapter_index: 0,
            encoder_name: name.to_string(),
            codec_display_name: format!("H.264 ({label})"),
            detection_stalled: false,
        });
    }
    None
}

fn preference(
    cards: &[Card],
    selected: Option<&Card>,
    encoder: impl Fn(&str) -> bool,
) -> Option<GpuInfo> {
    if let Some(card) = selected {
        // VA-API accepts a render node and can distinguish two identical
        // cards. Prefer it to a driver that selects its own default device.
        let one = std::slice::from_ref(card);
        if let Some(info) = preferred(one, |name| name == "h264_vaapi" && encoder(name))
            .or_else(|| preferred(one, &encoder))
        {
            return Some(info);
        }
    }
    preferred(cards, encoder)
}

pub(super) fn detect() -> Option<GpuInfo> {
    preference(&CARDS, SELECTED.get().copied(), |name| {
        ffmpeg_next::encoder::find_by_name(name).is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_card_selection_survives_drm_renumbering_and_falls_back_on_unplug() {
        let cards = [
            Card {
                pci: Some(Pci {
                    vendor: 0x10de,
                    device: 1,
                    slot: "0000:02:00.0".into(),
                }),
                vendor: GpuVendor::Nvidia,
                name: "Nvidia".into(),
                render: Some("/dev/dri/renderD128".into()),
                memory_mb: 0,
            },
            Card {
                pci: Some(Pci {
                    vendor: 0x8086,
                    device: 2,
                    slot: "0000:00:02.0".into(),
                }),
                vendor: GpuVendor::Intel,
                name: "Intel".into(),
                render: Some("/dev/dri/renderD131".into()),
                memory_mb: 0,
            },
        ];
        let key = "8086:0002@0000:00:02.0";
        let selected = resolve(&cards, key);
        assert_eq!(
            selected.unwrap().render.as_deref(),
            Some("/dev/dri/renderD131")
        );
        assert_eq!(
            preference(&cards, selected, |_| true).unwrap().encoder_name,
            "h264_vaapi"
        );
        assert_eq!(
            preference(&cards, selected, |c| !c.ends_with("vaapi"))
                .unwrap()
                .encoder_name,
            "h264_qsv"
        );
        assert_eq!(
            preference(&cards, selected, |c| c.ends_with("nvenc"))
                .unwrap()
                .encoder_name,
            "h264_nvenc"
        );
        let gone = resolve(&cards[..1], key);
        assert!(gone.is_none());
        assert_eq!(
            preference(&cards[..1], gone, |_| true)
                .unwrap()
                .encoder_name,
            "h264_nvenc"
        );
        assert!(resolve(&cards, "/dev/dri/renderD128").is_none());
    }

    #[test]
    fn use_only_a_compiled_codec_that_matches_an_installed_card() {
        let card = |vendor: GpuVendor, render: &str| Card {
            pci: None,
            vendor,
            name: vendor.to_string(),
            render: Some(render.to_owned()),
            memory_mb: 0,
        };
        let mut found = vec![];
        assert!(preferred(&found, |_| true).is_none());
        found.push(card(GpuVendor::Intel, "renderD128"));
        assert!(preferred(&found, |name| name == "h264_nvenc").is_none());
        assert_eq!(
            preferred(&found, |_| true).unwrap().encoder_name,
            "h264_qsv"
        );
        assert_eq!(
            preferred(&found, |name| name.ends_with("_vaapi"))
                .unwrap()
                .encoder_name,
            "h264_vaapi"
        );
        found.push(card(GpuVendor::Amd, "renderD129"));
        assert_eq!(vaapi(&found).unwrap().render.as_deref(), Some("renderD129"));
        found.push(card(GpuVendor::Nvidia, "renderD130"));
        assert_eq!(
            preferred(&found, |_| true).unwrap().encoder_name,
            "h264_nvenc"
        );
        assert!(preferred(&found, |_| false).is_none());
    }
}
