//! The arithmetic behind Windows' own readings.

use super::Reading;
use std::collections::HashMap;

pub(super) fn percent(id: &str, label: &str, value: f64) -> Reading {
    Reading {
        id: format!("windows/{id}"),
        label: label.into(),
        unit: "%".into(),
        value,
        source: "Windows",
    }
}

pub(super) fn used_memory(id: &str, label: &str, bytes: f64) -> Reading {
    Reading {
        id: format!("windows/{id}"),
        label: label.into(),
        unit: "GiB".into(),
        value: bytes / 1_073_741_824.0,
        source: "Windows",
    }
}

/// WDDM reports power as tenths of a percentage, never watts. A zero
/// field can also mean the driver doesn't supply that particular sensor.
#[derive(Default)]
pub(super) struct AdapterData {
    pub tenths_c: u32,
    pub fan_rpm: u32,
    pub max_fan: u32,
    pub memory_hz: u64,
    pub power_tenths_percent: u32,
}

impl AdapterData {
    pub fn append(&self, card: &str, name: &str, sample: &mut super::Sample) {
        let mut push = |key: &str, value: f64, unit: &str| {
            sample.readings.push(Reading {
                id: format!("windows/card/{card}/{key}"),
                label: name.into(),
                unit: unit.into(),
                value,
                source: "Windows",
            });
        };
        if (1..=2000).contains(&self.tenths_c) {
            push("temp", f64::from(self.tenths_c) / 10.0, "°C");
        }
        // A stopped fan is meaningful only on cards with an RPM sensor.
        if self.fan_rpm <= 100_000 && (self.fan_rpm > 0 || (1..=100_000).contains(&self.max_fan)) {
            push("fan", f64::from(self.fan_rpm), "RPM");
        }
        if (1..=10_000).contains(&self.power_tenths_percent) {
            push("power", f64::from(self.power_tenths_percent) / 10.0, "%");
        }
        if (1_000_000..=100_000_000_000).contains(&self.memory_hz) {
            push("clock", self.memory_hz as f64 / 1_000_000.0, "MHz");
        }
    }
}

pub(super) fn card_name(model: &str, slot: u32) -> String {
    let model = model.trim();
    let short = [
        "NVIDIA GeForce ",
        "AMD Radeon(TM) ",
        "AMD Radeon ",
        "Intel(R) ",
    ]
    .into_iter()
    .find_map(|p| model.strip_prefix(p))
    .unwrap_or(model);
    let short = match short {
        "Graphics" if model.starts_with("AMD") => "Radeon",
        "" => "GPU",
        other => other,
    };
    let mut name: String = short.chars().filter(|c| !c.is_control()).take(40).collect();
    if slot > 1 {
        name.push_str(&format!(" #{slot}"));
    }
    name
}

/// The system reading and each adapter's contribution, from one PDH query.
/// The LUID only joins this sample to DXGI. Never persist a boot-local ID.
#[derive(Default)]
pub(super) struct AdapterValues {
    pub overall: Option<f64>,
    pub by_luid: HashMap<(u32, u32), f64>,
}

impl AdapterValues {
    fn record(&mut self, name: &str, value: f64, combine: fn(f64, f64) -> f64) {
        self.overall = Some(
            self.overall
                .map_or(value, |previous| combine(previous, value)),
        );
        // Keep the aggregate on systems with a different counter naming
        // scheme, but do not guess which card an unknown name refers to.
        if let Some(luid) = adapter_luid(name) {
            self.by_luid
                .entry(luid)
                .and_modify(|prev| *prev = combine(*prev, value))
                .or_insert(value);
        }
    }
}

fn adapter_luid(name: &str) -> Option<(u32, u32)> {
    // e.g. luid_0x00000000_0x0001322e_phys_0_eng_1. Width and case vary.
    let (pair, suffix) = name.strip_prefix("luid_")?.split_once("_phys_")?;
    let (high, low) = pair.split_once('_')?;
    let parse = |part: &str| {
        let part = part
            .strip_prefix("0x")
            .or_else(|| part.strip_prefix("0X"))?;
        if part.len() > 8 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(part, 16).ok()
    };
    let physical = if let Some((id, engine)) = suffix.split_once("_eng_") {
        engine.parse::<u32>().ok()?;
        id
    } else {
        suffix
    };
    physical.parse::<u32>().ok()?;
    Some((parse(high)?, parse(low)?))
}

/// Adapter memory is already summed over processes. Exclude any totals
/// and count each physical adapter once, including on hybrid laptops.
pub(super) fn dedicated_memory<'a>(values: impl Iterator<Item = (&'a str, f64)>) -> AdapterValues {
    let mut adapters = HashMap::new();
    for (name, bytes) in values {
        if name.starts_with("luid_") && name.contains("_phys_") && bytes.is_finite() && bytes >= 0.0
        {
            adapters.insert(name, bytes);
        }
    }
    let mut result = AdapterValues::default();
    for (name, bytes) in adapters {
        result.record(name, bytes, |a, b| a + b);
    }
    result.overall = result.overall.filter(|n| n.is_finite());
    result.by_luid.retain(|_, n| n.is_finite());
    result
}

/// GetSystemTimes' totals since startup, in 100 ns. Kernel time includes idle.
#[derive(Clone, Copy)]
pub(super) struct CpuTimes {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
}

pub(super) fn cpu_percent(before: CpuTimes, after: CpuTimes) -> Option<f64> {
    let idle = after.idle.checked_sub(before.idle)?;
    let kernel = after.kernel.checked_sub(before.kernel)?;
    let user = after.user.checked_sub(before.user)?;
    let total = kernel.checked_add(user)?;
    (total > 0 && idle <= total).then(|| (total - idle) as f64 * 100.0 / total as f64)
}

pub(super) fn memory_percent(total: u64, available: u64) -> Option<f64> {
    (total > 0 && available <= total).then(|| (total - available) as f64 * 100.0 / total as f64)
}

/// The busiest engine of any GPU, which is how Task Manager sums up a GPU.
/// `engines` are the "GPU Engine" counter's instances, one per process and
/// engine: `pid_1_luid_0x0_0xC2F0_phys_0_eng_0_engtype_3D`.
pub(super) fn gpu_percent<'a>(engines: impl Iterator<Item = (&'a str, f64)>) -> AdapterValues {
    let mut by_engine = HashMap::<&str, f64>::new();
    for (instance, value) in engines {
        if let Some(engine) = engine(instance).filter(|_| value.is_finite() && value >= 0.0) {
            *by_engine.entry(engine).or_default() += value;
        }
    }
    let mut result = AdapterValues::default();
    for (name, value) in by_engine {
        result.record(name, value.min(100.0), f64::max);
    }
    result
}

/// The instance name without its process and engine type.
fn engine(instance: &str) -> Option<&str> {
    let engine = &instance[instance.find("luid_")?..];
    let engine = &engine[..engine.find("_engtype_")?];
    (engine.contains("_phys_") && engine.contains("_eng_")).then_some(engine)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_sensor_units_work_for_multiple_gpus_and_a_stopped_fan() {
        let mut sample = super::super::Sample::default();
        let data = AdapterData {
            tenths_c: 332,
            fan_rpm: 0,
            max_fan: 3600,
            memory_hz: 15_001_000_000,
            power_tenths_percent: 136,
        };
        data.append(
            "first",
            &card_name("NVIDIA GeForce RTX 5080", 1),
            &mut sample,
        );
        data.append("second", &card_name("AMD Radeon RX 7600S", 1), &mut sample);
        let r = &sample.readings;
        assert_eq!(r.len(), 8);
        assert_eq!(r[0].label, "RTX 5080");
        assert_eq!(r[4].label, "RX 7600S");
        assert_ne!(r[0].id, r[4].id);
        assert_eq!((r[0].value, r[0].unit.as_str()), (33.2, "°C"));
        assert_eq!((r[1].value, r[1].unit.as_str()), (0.0, "RPM"));
        assert_eq!((r[2].value, r[2].unit.as_str()), (13.6, "%"));
        assert_eq!((r[3].value, r[3].unit.as_str()), (15001.0, "MHz"));
        assert_eq!(card_name("AMD Radeon(TM) Graphics", 1), "Radeon");
        assert_eq!(card_name("Intel(R) Arc", 2), "Arc #2");
    }

    #[test]
    fn unsupported_graphics_fields_do_not_become_zero_or_giant_readings() {
        let mut sample = super::super::Sample::default();
        AdapterData::default().append("first", "GPU", &mut sample);
        AdapterData {
            tenths_c: u32::MAX,
            fan_rpm: u32::MAX,
            max_fan: u32::MAX,
            memory_hz: u64::MAX,
            power_tenths_percent: u32::MAX,
        }
        .append("second", "GPU", &mut sample);
        assert!(sample.readings.is_empty());
    }

    #[test]
    fn percent_keeps_the_key_independent_of_the_shown_name() {
        let reading = percent("memory", "RAM", 37.5);
        assert_eq!(reading.id, "windows/memory");
        assert_eq!(reading.source, "Windows");
        assert_eq!(reading.unit, "%");
        assert_eq!(reading.value, 37.5);
    }

    fn times(idle: u64, kernel: u64, user: u64) -> CpuTimes {
        CpuTimes { idle, kernel, user }
    }

    #[test]
    fn cpu_counts_idle_once() {
        let before = times(100, 200, 50);
        assert_eq!(cpu_percent(before, times(160, 280, 70)), Some(40.0));
        assert_eq!(cpu_percent(before, times(200, 300, 50)), Some(0.0));
    }

    #[test]
    fn cpu_refuses_counters_that_stand_still_or_go_back() {
        let before = times(100, 200, 50);
        assert_eq!(cpu_percent(before, before), None);
        assert_eq!(cpu_percent(before, times(90, 300, 60)), None);
        assert_eq!(cpu_percent(before, times(300, 210, 50)), None);
    }

    #[test]
    fn memory_uses_binary_units_and_counts_each_adapter_once() {
        let a = "luid_0x0_0xA_phys_0";
        let b = "luid_0x0_0xB_phys_0";
        let gib = 1_073_741_824.0;
        let values = [(a, gib), (b, gib * 0.5), (a, gib), ("_Total", gib * 1.5)];
        let counters = dedicated_memory(values.into_iter());
        assert_eq!(counters.by_luid[&(0, 10)], gib);
        assert_eq!(counters.by_luid[&(0, 11)], gib * 0.5);
        let bytes = counters.overall.unwrap();
        let reading = used_memory("vram", "VRAM", bytes);
        assert_eq!(reading.value, 1.5);
        assert_eq!(reading.unit, "GiB");
        assert_eq!(dedicated_memory([(a, 0.0)].into_iter()).overall, Some(0.0));
        assert!(
            dedicated_memory([(a, f64::NAN), (b, -1.0), ("_Total", 4.0)].into_iter())
                .overall
                .is_none()
        );
    }

    #[test]
    fn per_card_counters_follow_both_halves_of_the_luid_not_the_adapter_index() {
        let first = (0x80000001, 0x1322e);
        let second = (0, 0x1322e);
        let engines = gpu_percent(
            [
                (
                    "pid_1_luid_0x80000001_0x0001322E_phys_0_eng_0_engtype_3D",
                    20.0,
                ),
                (
                    "pid_2_luid_0x80000001_0x0001322E_phys_0_eng_0_engtype_3D",
                    10.0,
                ),
                (
                    "pid_2_luid_0x80000001_0x0001322E_phys_1_eng_1_engtype_Copy",
                    25.0,
                ),
                (
                    "pid_3_luid_0x00000000_0x0001322e_phys_0_eng_1_engtype_Copy",
                    85.0,
                ),
            ]
            .into_iter(),
        );
        assert_eq!(engines.overall, Some(85.0));
        assert_eq!(engines.by_luid[&first], 30.0);
        assert_eq!(engines.by_luid[&second], 85.0);
        let bytes = dedicated_memory(
            [
                ("luid_0x0_0x1322e_phys_0", 15.0),
                ("luid_0x80000001_0x1322e_phys_1", 4.0),
                ("luid_0x80000001_0x1322e_phys_0", 1.0),
            ]
            .into_iter(),
        );
        assert_eq!(bytes.overall, Some(20.0));
        assert_eq!(bytes.by_luid[&first], 5.0);
        assert_eq!(bytes.by_luid[&second], 15.0);
        for invalid in [
            "_Total",
            "luid_0x0_0x_phys_0",
            "luid_0x0_0x000000000_phys_0",
            "luid_0x0_0x01_phys_0_eng_BAD",
            "luid_0x0_0x01_phys_0_extra",
        ] {
            assert_eq!(adapter_luid(invalid), None);
        }
    }

    #[test]
    fn memory_needs_a_sensible_total() {
        assert_eq!(memory_percent(1000, 250), Some(75.0));
        assert_eq!(memory_percent(0, 0), None);
        assert_eq!(memory_percent(10, 11), None);
    }

    #[test]
    fn gpu_adds_processes_and_takes_the_busiest_engine() {
        let engines = [
            ("pid_1_luid_0x0_0xA_phys_0_eng_0_engtype_3D", 30.0),
            ("pid_2_luid_0x0_0xA_phys_0_eng_0_engtype_3D", 25.0),
            ("pid_1_luid_0x0_0xA_phys_0_eng_1_engtype_Copy", 40.0),
            // Another GPU's engine 0 is a different engine.
            ("pid_1_luid_0x0_0xB_phys_0_eng_0_engtype_3D", 50.0),
        ];
        let counters = gpu_percent(engines.into_iter());
        assert_eq!(counters.overall, Some(55.0));
        assert_eq!(counters.by_luid[&(0, 10)], 55.0);
        assert_eq!(counters.by_luid[&(0, 11)], 50.0);
    }

    #[test]
    fn gpu_ignores_what_it_cannot_read() {
        let engine = "pid_1_luid_0x0_0xA_phys_0_eng_0_engtype_3D";
        assert_eq!(gpu_percent([].into_iter()).overall, None);
        assert_eq!(
            gpu_percent([("_Total", 9.0), (engine, f64::NAN), (engine, -1.0)].into_iter()).overall,
            None
        );
        assert_eq!(gpu_percent([(engine, 0.0)].into_iter()).overall, Some(0.0));
        assert_eq!(
            gpu_percent([(engine, 70.0), (engine, 70.0)].into_iter()).overall,
            Some(100.0)
        );
    }
}
