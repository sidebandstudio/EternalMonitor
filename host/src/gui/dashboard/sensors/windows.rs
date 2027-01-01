//! The Windows calls. Everything here only reads.

use super::{hwinfo, native, rtss, Sample, Sources, Warning};
use std::time::Instant;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, FILETIME, HANDLE};
use windows::Win32::System::Memory::{
    MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery, FILE_MAP_READ,
    MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MEM_COMMIT,
};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W,
    PDH_FMT_DOUBLE, PDH_MORE_DATA,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, RegOpenKeyExW, RegQueryInfoKeyW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, RRF_RT_REG_SZ,
};
use windows::Win32::System::SystemInformation::{
    GetSystemTimeAsFileTime, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::GetSystemTimes;

#[derive(Default)]
pub(super) struct Sampler {
    cpu: Option<native::CpuTimes>,
    gpu: Option<GpuQuery>,
    cards: Option<super::graphics::Cards>,
    rtss: rtss::Tracker,
}

impl Sampler {
    pub(super) fn sample(&mut self, sources: Sources, sample: &mut Sample) {
        let (loads, memory) = if sources.native {
            self.native(sample)
        } else {
            // The next difference must not span the time it was off.
            self.cpu = None;
            self.gpu = None;
            Default::default()
        };
        if sources.native && sources.gpu_sensors {
            if self.cards.as_ref().is_none_or(|cards| !cards.current()) {
                self.cards = super::graphics::Cards::open();
            }
            if let Some(cards) = &mut self.cards {
                cards.sample(sample);
                cards.usage(sample, &loads, &memory);
            }
        } else {
            self.cards = None;
        }
        if sources.hwinfo {
            read_hwinfo(sample);
        }
        if sources.rtss {
            match Mapping::open(w!("RTSSSharedMemoryV2")) {
                Some(memory) => {
                    let read = |at, out: &mut [u8]| memory.read(at, out);
                    self.rtss.read(&read, Instant::now(), sample);
                }
                None => {
                    self.rtss = Default::default();
                    sample.warnings.push(Warning::RtssClosed);
                }
            }
        } else {
            self.rtss = Default::default();
        }
    }

    fn native(&mut self, sample: &mut Sample) -> (native::AdapterValues, native::AdapterValues) {
        let times = cpu_times();
        if let (Some(before), Some(after)) = (self.cpu, times) {
            let value = native::cpu_percent(before, after);
            sample
                .readings
                .extend(value.map(|value| native::percent("cpu", "CPU", value)));
        }
        if times.is_none() {
            sample.warnings.push(Warning::Cpu);
        }
        self.cpu = times;

        match memory_usage() {
            Some((value, bytes)) => {
                sample
                    .readings
                    .push(native::percent("memory", "Memory", value));
                sample
                    .readings
                    .push(native::used_memory("ram-used", "RAM used", bytes as f64));
            }
            None => sample.warnings.push(Warning::Memory),
        }

        let first = self.gpu.is_none();
        self.gpu = self.gpu.take().or_else(GpuQuery::open);
        let collected = self.gpu.as_ref().is_some_and(GpuQuery::collect);
        if !collected {
            // Opened again next time.
            self.gpu = None;
        }
        // Dedicated memory is an absolute value. A machine without this
        // counter can still report engine load.
        let memory = self
            .gpu
            .as_ref()
            .and_then(GpuQuery::dedicated_memory)
            .unwrap_or_default();
        if let Some(bytes) = memory.overall {
            sample
                .readings
                .push(native::used_memory("vram", "VRAM used", bytes));
        }
        // A rate needs two collections.
        let mut loads = native::AdapterValues::default();
        if !(collected && first) {
            loads = self
                .gpu
                .as_ref()
                .and_then(GpuQuery::percent)
                .unwrap_or_default();
            match loads.overall {
                Some(value) => sample.readings.push(native::percent("gpu", "GPU", value)),
                None => sample.warnings.push(Warning::Gpu),
            }
        }
        (loads, memory)
    }
}

fn ticks(time: FILETIME) -> u64 {
    u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
}

fn cpu_times() -> Option<native::CpuTimes> {
    let (mut idle, mut kernel, mut user) = Default::default();
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    Some(native::CpuTimes {
        idle: ticks(idle),
        kernel: ticks(kernel),
        user: ticks(user),
    })
}

fn memory_usage() -> Option<(f64, u64)> {
    let mut memory = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut memory) }.ok()?;
    let percent = native::memory_percent(memory.ullTotalPhys, memory.ullAvailPhys)?;
    Some((percent, memory.ullTotalPhys - memory.ullAvailPhys))
}

/// Windows' "GPU Engine" counters, from WDDM 2.0 drivers on.
struct GpuQuery {
    query: isize,
    counter: isize,
    memory: isize,
}

impl GpuQuery {
    fn open() -> Option<Self> {
        let mut gpu = Self {
            query: 0,
            counter: 0,
            memory: 0,
        };
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut gpu.query) } != 0 {
            gpu.query = 0;
            return None;
        }
        let path = w!("\\GPU Engine(*)\\Utilization Percentage");
        let added = unsafe { PdhAddEnglishCounterW(gpu.query, path, 0, &mut gpu.counter) };
        if added != 0 {
            return None;
        }
        let path = w!("\\GPU Adapter Memory(*)\\Dedicated Usage");
        if unsafe { PdhAddEnglishCounterW(gpu.query, path, 0, &mut gpu.memory) } != 0 {
            gpu.memory = 0;
        }
        Some(gpu)
    }

    fn collect(&self) -> bool {
        unsafe { PdhCollectQueryData(self.query) == 0 }
    }

    fn percent(&self) -> Option<native::AdapterValues> {
        let values = self.values(self.counter)?;
        Some(native::gpu_percent(
            values.iter().map(|(name, value)| (name.as_str(), *value)),
        ))
    }

    fn dedicated_memory(&self) -> Option<native::AdapterValues> {
        let values = self.values(self.memory)?;
        Some(native::dedicated_memory(
            values.iter().map(|(name, value)| (name.as_str(), *value)),
        ))
    }

    fn values(&self, counter: isize) -> Option<Vec<(String, f64)>> {
        if counter == 0 {
            return None;
        }
        const ITEM: usize = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        const BYTES_MAX: usize = 8 << 20;
        let (mut bytes, mut count) = (0u32, 0u32);
        let status = unsafe {
            PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut bytes, &mut count, None)
        };
        if status != PDH_MORE_DATA || bytes as usize > BYTES_MAX {
            return None;
        }
        // The names are behind the items, in the same buffer.
        let mut items =
            vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); (bytes as usize).div_ceil(ITEM)];
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut bytes,
                &mut count,
                Some(items.as_mut_ptr()),
            )
        };
        if status != 0 {
            return None;
        }
        let values = items
            .iter()
            .take(count as usize)
            .filter(|item| {
                matches!(
                    item.FmtValue.CStatus,
                    PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
                )
            })
            .filter_map(|item| unsafe {
                Some((
                    item.szName.to_string().ok()?,
                    item.FmtValue.Anonymous.doubleValue,
                ))
            })
            .collect();
        Some(values)
    }
}

impl Drop for GpuQuery {
    fn drop(&mut self) {
        if self.query != 0 {
            unsafe { PdhCloseQuery(self.query) };
        }
    }
}

fn read_hwinfo(sample: &mut Sample) {
    // Under HKLM when HWiNFO runs without administrator rights.
    let newest = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .filter_map(|root| Key::open(root, w!("Software\\HWiNFO64\\VSB")))
        .filter_map(|key| Some((key.written()?, key)))
        .max_by_key(|(written, _)| *written);
    let Some((written, key)) = newest else {
        sample.warnings.push(Warning::Gadget);
        return;
    };
    read_gadget(&key, written, sample);
}

fn read_gadget(key: &Key, mut written: u64, sample: &mut Sample) {
    // HWiNFO writes value by value; keep only rows no write came between.
    for _ in 0..3 {
        if !hwinfo::is_fresh(written, ticks(unsafe { GetSystemTimeAsFileTime() })) {
            sample.warnings.push(Warning::Stale);
            return;
        }
        let rows = hwinfo::rows(|name| key.string(name));
        match key.written() {
            Some(after) if after == written => return hwinfo::read(&rows, sample),
            Some(after) => written = after,
            None => break,
        }
    }
    sample.warnings.push(Warning::Changed);
}

struct Key(HKEY);

impl Key {
    fn open(root: HKEY, path: PCWSTR) -> Option<Self> {
        let mut key = HKEY::default();
        let status = unsafe { RegOpenKeyExW(root, path, 0, KEY_QUERY_VALUE, &mut key) };
        (status == ERROR_SUCCESS).then_some(Self(key))
    }

    /// When any value under the key last changed.
    fn written(&self) -> Option<u64> {
        let mut time = FILETIME::default();
        let status = unsafe {
            RegQueryInfoKeyW(
                self.0,
                PWSTR::null(),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(&mut time),
            )
        };
        (status == ERROR_SUCCESS).then(|| ticks(time))
    }

    /// `None` when it is missing, is not text or is over 255 characters.
    fn string(&self, name: &str) -> Option<String> {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut text = [0u16; 256];
        let mut bytes = std::mem::size_of_val(&text) as u32;
        let status = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(text.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        let text = text.split(|unit| *unit == 0).next()?;
        (status == ERROR_SUCCESS).then(|| String::from_utf16_lossy(text))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

/// Another program's shared memory, mapped read-only for one sample.
struct Mapping {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

impl Mapping {
    fn open(name: PCWSTR) -> Option<Self> {
        unsafe {
            let handle = OpenFileMappingW(FILE_MAP_READ.0, false, name).ok()?;
            let view = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, 0);
            let mut mapping = Self {
                handle,
                view,
                len: 0,
            };
            if view.Value.is_null() {
                return None;
            }
            let mut info = MEMORY_BASIC_INFORMATION::default();
            let size = std::mem::size_of_val(&info);
            if VirtualQuery(Some(view.Value), &mut info, size) == size && info.State == MEM_COMMIT {
                mapping.len = info.RegionSize;
            }
            Some(mapping)
        }
    }

    fn read(&self, at: usize, out: &mut [u8]) -> bool {
        if at.checked_add(out.len()).is_none_or(|end| end > self.len) {
            return false;
        }
        let from = self.view.Value.cast::<u8>().cast_const();
        for (index, byte) in out.iter_mut().enumerate() {
            // Volatile: the other program may be writing.
            *byte = unsafe { from.add(at + index).read_volatile() };
        }
        true
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            if !self.view.Value.is_null() {
                let _ = UnmapViewOfFile(self.view);
            }
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows::Win32::System::Memory::{CreateFileMappingW, PAGE_READWRITE};

    #[test]
    fn windows_readings_have_valid_units_and_ranges() {
        let mut sampler = Sampler::default();
        let mut first = Sample::default();
        sampler.sample(Sources::default(), &mut first);
        assert!(first.readings.iter().any(|r| r.id == "windows/memory"));
        assert!(!first.readings.iter().any(|r| r.id == "windows/cpu"));
        std::thread::sleep(std::time::Duration::from_millis(500));
        let mut second = Sample::default();
        sampler.sample(Sources::default(), &mut second);
        assert!(second.readings.iter().any(|r| r.id == "windows/cpu"));
        // A build machine may have no GPU counters; then it says so.
        assert!(
            second.readings.iter().any(|r| r.id == "windows/gpu")
                || second.warnings.contains(&Warning::Gpu)
        );
        assert!(second
            .readings
            .iter()
            .any(|r| r.id == "windows/ram-used" && r.unit == "GiB"));
        for reading in second.readings {
            match reading.unit.as_str() {
                "%" if !reading.id.ends_with("/power") => {
                    assert!((0.0..=100.0).contains(&reading.value), "{reading:?}")
                }
                "GiB" | "%" | "RPM" | "MHz" | "°C" => {
                    assert!(reading.value.is_finite() && reading.value >= 0.0)
                }
                _ => panic!("unexpected reading: {reading:?}"),
            }
        }
    }

    /// Exercise the actual registry reader against a volatile key owned by
    /// this test. Never open a writable handle to HWiNFO's settings.
    #[test]
    fn reads_windows_gadget_values_across_empty_slots() {
        use windows::Win32::System::Registry::{
            RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW, KEY_SET_VALUE, REG_CREATED_NEW_KEY,
            REG_CREATE_KEY_DISPOSITION, REG_OPTION_VOLATILE, REG_SZ,
        };

        struct Remove(Vec<u16>);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(self.0.as_ptr())) };
            }
        }

        let path = format!(
            r"Software\EternalMonitor-Sensor-Test-{}-{}",
            std::process::id(),
            ticks(unsafe { GetSystemTimeAsFileTime() })
        );
        let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut key = HKEY::default();
        let mut disposition = REG_CREATE_KEY_DISPOSITION::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(path.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                Some(&mut disposition),
            )
        };
        assert_eq!(status, ERROR_SUCCESS);
        let writer = Key(key);
        assert_eq!(disposition, REG_CREATED_NEW_KEY);
        let remove = Remove(path);
        for (name, value) in [
            (w!("Sensor7"), "GPU"),
            (w!("Label7"), "Temperatur °C"),
            (w!("Value7"), "52,5 °C"),
            (w!("ValueRaw7"), "52,5"),
        ] {
            let bytes: Vec<u8> = value
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            assert_eq!(
                unsafe { RegSetValueExW(writer.0, name, 0, REG_SZ, Some(&bytes)) },
                ERROR_SUCCESS
            );
        }
        drop(writer);
        let reader = Key::open(HKEY_CURRENT_USER, PCWSTR(remove.0.as_ptr())).unwrap();
        let mut sample = Sample::default();
        read_gadget(&reader, reader.written().unwrap(), &mut sample);
        assert!(sample.warnings.is_empty());
        assert_eq!(sample.readings.len(), 1);
        let reading = &sample.readings[0];
        assert_eq!(reading.label, "Temperatur °C");
        assert_eq!(reading.unit, "°C");
        assert_eq!(reading.value, 52.5);
        read_gadget(&reader, 0, &mut sample);
        assert_eq!(sample.warnings, [Warning::Stale]);
        assert_eq!(sample.readings.len(), 1);
    }

    #[test]
    fn a_mapping_is_read_within_its_bounds() {
        let name = format!("EternalSensorsTest{}", std::process::id());
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let name = PCWSTR(name.as_ptr());
        assert!(Mapping::open(name).is_none());
        let section = unsafe {
            CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, 4096, name)
        }
        .unwrap();
        let mapping = Mapping::open(name).unwrap();
        let mut bytes = [1; 4];
        assert!(mapping.read(4092, &mut bytes));
        assert_eq!(bytes, [0; 4]);
        assert!(!mapping.read(mapping.len - 3, &mut bytes));
        assert!(!mapping.read(usize::MAX, &mut bytes));
        // A producer writes two samples through another view of this
        // mapping. Only the selected foreground entry should reach the UI.
        let view = unsafe {
            MapViewOfFile(
                section,
                windows::Win32::System::Memory::FILE_MAP_WRITE,
                0,
                0,
                4096,
            )
        };
        assert!(!view.Value.is_null());
        let producer = Mapping {
            handle: section,
            view,
            len: 4096,
        };
        let put = |offset: usize, value: u32| {
            assert!(offset + 4 <= producer.len && offset.is_multiple_of(4));
            // SAFETY: the mapped page is writable, in bounds and u32-aligned.
            unsafe {
                producer
                    .view
                    .Value
                    .cast::<u8>()
                    .add(offset)
                    .cast::<u32>()
                    .write_volatile(value)
            };
        };
        for (i, n) in [0x5254_5353, 0x0002_0010, 400, 128, 2]
            .into_iter()
            .enumerate()
        {
            put(i * 4, n);
        }
        put(64, 1);
        put(68, 51);
        let mut tracker = rtss::Tracker::default();
        let mut sample = Sample::default();
        let now = Instant::now();
        for step in 0..2 {
            for (offset, pid, frames) in [(128, 47, 30), (528, 51, 72)] {
                put(offset, pid);
                put(offset + 268, 1000 + step * 1000);
                put(offset + 272, 2000 + step * 1000);
                put(offset + 276, frames);
            }
            tracker.read(
                &|at, out| mapping.read(at, out),
                now + std::time::Duration::from_secs(step.into()),
                &mut sample,
            );
            assert!(sample.warnings.is_empty());
            assert_eq!(sample.readings.len(), 2 * step as usize);
        }
        assert_eq!(sample.readings[0].value, 72.0);
        assert_eq!(sample.readings[1].value, 1000.0 / 72.0);
        assert_eq!(sample.readings[0].id, "rtss/fps");
    }
}
