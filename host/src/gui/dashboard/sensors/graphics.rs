//! Read-only WDDM adapter sensors. The worker owns a DXGI snapshot but
//! never creates a graphics device or holds an open kernel handle between
//! samples. An unsupported query should not take away the CPU/GPU counters.

use super::{
    native::{self, AdapterData, AdapterValues},
    Sample,
};
use ::windows::{
    Wdk::Graphics::Direct3D::{
        D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, D3DKMT_ADAPTERTYPE,
        D3DKMT_ADAPTER_PERFDATA, D3DKMT_ADAPTER_PERFDATACAPS, D3DKMT_CLOSEADAPTER,
        D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO, KMTQAITYPE_ADAPTERPERFDATA,
        KMTQAITYPE_ADAPTERPERFDATA_CAPS, KMTQAITYPE_ADAPTERTYPE,
    },
    Win32::{
        Foundation::LUID,
        Graphics::Dxgi::{
            CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_REMOTE, DXGI_ADAPTER_FLAG_SOFTWARE,
        },
    },
};
use std::{collections::HashMap, mem::size_of_val};

pub(super) struct Cards {
    factory: IDXGIFactory1,
    cards: Vec<Card>,
}

struct Card {
    luid: LUID,
    key: String,
    name: String,
    max_fan: Option<u32>,
}

impl Cards {
    pub(super) fn open() -> Option<Self> {
        // SAFETY: DXGI returns owned interfaces. The sampler lives on a
        // single worker thread and only needs descriptors, never a device.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
        let mut cards = Vec::new();
        let mut seen = HashMap::new();
        let skip = (DXGI_ADAPTER_FLAG_SOFTWARE.0 | DXGI_ADAPTER_FLAG_REMOTE.0) as u32;
        for index in 0..32 {
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
                break;
            };
            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                continue;
            };
            if desc.Flags & skip != 0 || desc.VendorId == 0 {
                continue;
            }
            // An indirect display can expose its render GPU's descriptor
            // and counters again. Check the display adapter itself before
            // assigning a slot. Do not merge identical physical cards.
            if !Handle::open(desc.AdapterLuid).is_some_and(|h| h.renders()) {
                continue;
            }
            // The LUID changes at reboot. Keep choices tied to the model,
            // with a separate slot for two cards of the same type.
            let kind = (desc.VendorId, desc.DeviceId, desc.SubSysId);
            let slot = seen.entry(kind).or_insert(0u32);
            *slot += 1;
            let key = format!("{:04x}-{:04x}-{:08x}-{}", kind.0, kind.1, kind.2, slot);
            let n = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let model = String::from_utf16_lossy(&desc.Description[..n]);
            let name = super::native::card_name(&model, *slot);
            let card = Card {
                luid: desc.AdapterLuid,
                key,
                name,
                max_fan: None,
            };
            cards.push((desc.DedicatedVideoMemory, card));
        }
        // Put the discrete GPU first on hybrid laptops, even when the
        // integrated GPU owns the desktop. Selection is still per card.
        cards.sort_by_key(|(bytes, _)| std::cmp::Reverse(*bytes));
        Some(Self {
            factory,
            cards: cards.into_iter().map(|(_, card)| card).collect(),
        })
    }

    pub(super) fn current(&self) -> bool {
        // SAFETY: the sampler owns the factory until it drops this snapshot.
        unsafe { self.factory.IsCurrent().as_bool() }
    }

    /// The same PDH samples as the aggregate counters, joined to physical
    /// graphics cards only. A temperature query can fail independently.
    pub(super) fn usage(&self, sample: &mut Sample, loads: &AdapterValues, memory: &AdapterValues) {
        for card in &self.cards {
            let luid = (card.luid.HighPart as u32, card.luid.LowPart);
            if let Some(&value) = loads.by_luid.get(&luid) {
                sample.readings.push(native::percent(
                    &format!("card/{}/load", card.key),
                    &card.name,
                    value,
                ));
            }
            if let Some(&bytes) = memory.by_luid.get(&luid) {
                sample.readings.push(native::used_memory(
                    &format!("card/{}/vram", card.key),
                    &card.name,
                    bytes,
                ));
            }
        }
    }

    pub(super) fn sample(&mut self, sample: &mut Sample) {
        for card in &mut self.cards {
            if let Some(data) = card.read() {
                data.append(&card.key, &card.name, sample);
            }
        }
    }
}

struct Handle(u32);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this owns one successful open on the current thread.
        let _ = unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: self.0 }) };
    }
}

impl Handle {
    fn open(luid: LUID) -> Option<Self> {
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: luid,
            ..Default::default()
        };
        // SAFETY: Windows fills a caller-owned, initialized descriptor.
        unsafe { D3DKMTOpenAdapterFromLuid(&mut open) }.ok().ok()?;
        Some(Self(open.hAdapter))
    }

    fn renders(&self) -> bool {
        let mut kind = D3DKMT_ADAPTERTYPE::default();
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.0,
            Type: KMTQAITYPE_ADAPTERTYPE,
            pPrivateDriverData: std::ptr::from_mut(&mut kind).cast(),
            PrivateDriverDataSize: size_of_val(&kind) as u32,
        };
        // SAFETY: Windows writes the adapter type synchronously into a
        // matching buffer. The Value member covers all 32 flag bits.
        unsafe {
            D3DKMTQueryAdapterInfo(&mut query).is_ok() && hardware_renderer(kind.Anonymous.Value)
        }
    }
}

fn hardware_renderer(bits: u32) -> bool {
    // D3DKMT_ADAPTERTYPE in d3dkmthk.h. The bindings expose the union raw.
    const RENDER: u32 = 1;
    const SOFTWARE: u32 = 1 << 2;
    const INDIRECT: u32 = 1 << 6;
    bits & (RENDER | SOFTWARE | INDIRECT) == RENDER
}

impl Card {
    fn read(&mut self) -> Option<AdapterData> {
        let handle = Handle::open(self.luid)?;
        let mut data = D3DKMT_ADAPTER_PERFDATA::default();
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: handle.0,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: std::ptr::from_mut(&mut data).cast(),
            PrivateDriverDataSize: size_of_val(&data) as u32,
        };
        // SAFETY: the query type and size match the live output buffer.
        // This is a synchronous read of the first physical adapter.
        unsafe { D3DKMTQueryAdapterInfo(&mut query) }.ok().ok()?;
        let max_fan = *self.max_fan.get_or_insert_with(|| {
            let mut caps = D3DKMT_ADAPTER_PERFDATACAPS::default();
            let mut query = D3DKMT_QUERYADAPTERINFO {
                hAdapter: handle.0,
                Type: KMTQAITYPE_ADAPTERPERFDATA_CAPS,
                pPrivateDriverData: std::ptr::from_mut(&mut caps).cast(),
                PrivateDriverDataSize: size_of_val(&caps) as u32,
            };
            // SAFETY: the caps buffer lives through this synchronous query.
            if unsafe { D3DKMTQueryAdapterInfo(&mut query) }.is_ok() {
                caps.MaxFanRPM
            } else {
                0
            }
        });
        Some(AdapterData {
            tenths_c: data.Temperature,
            fan_rpm: data.FanRPM,
            max_fan,
            memory_hz: data.MemoryFrequency,
            power_tenths_percent: data.Power,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indirect_displays_do_not_repeat_their_render_gpus_readings() {
        assert!(!hardware_renderer(0x342));
        assert!(!hardware_renderer(0x105));
        assert!(hardware_renderer(0x31b));
        assert!(hardware_renderer(0x2323));
        assert!(hardware_renderer(1));
    }

    #[test]
    fn live_driver_readings_have_stable_ids_and_supported_units() {
        let Some(mut cards) = Cards::open() else {
            return;
        };
        let mut sample = Sample::default();
        cards.sample(&mut sample);
        let mut seen = std::collections::HashSet::new();
        for item in &sample.readings {
            assert!(seen.insert(item.id.as_str()));
            assert!(item.value.is_finite() && item.value >= 0.0);
            assert!(matches!(item.unit.as_str(), "°C" | "RPM" | "MHz" | "%"));
        }
        let mut again = Sample::default();
        cards.sample(&mut again);
        for r in again.readings.iter().filter(|r| r.unit == "°C") {
            if sample
                .readings
                .iter()
                .any(|s| s.label == r.label && s.unit == r.unit)
            {
                assert!(seen.contains(r.id.as_str()));
            }
        }
    }
}
