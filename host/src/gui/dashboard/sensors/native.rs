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

/// Adapter memory is already summed over processes. Exclude any totals
/// and count each physical adapter once, including on hybrid laptops.
pub(super) fn dedicated_memory<'a>(values: impl Iterator<Item = (&'a str, f64)>) -> Option<f64> {
    let mut adapters = HashMap::new();
    for (name, bytes) in values {
        if name.starts_with("luid_") && name.contains("_phys_") && bytes.is_finite() && bytes >= 0.0
        {
            adapters.insert(name, bytes);
        }
    }
    let total = adapters.values().sum::<f64>();
    (!adapters.is_empty() && total.is_finite()).then_some(total)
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
pub(super) fn gpu_percent<'a>(engines: impl Iterator<Item = (&'a str, f64)>) -> Option<f64> {
    let mut by_engine = HashMap::<&str, f64>::new();
    for (instance, value) in engines {
        if let Some(engine) = engine(instance).filter(|_| value.is_finite() && value >= 0.0) {
            *by_engine.entry(engine).or_default() += value;
        }
    }
    by_engine
        .into_values()
        .reduce(f64::max)
        .map(|v| v.min(100.0))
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
        let bytes = dedicated_memory(values.into_iter()).unwrap();
        let reading = used_memory("vram", "VRAM", bytes);
        assert_eq!(reading.value, 1.5);
        assert_eq!(reading.unit, "GiB");
        assert_eq!(dedicated_memory([(a, 0.0)].into_iter()), Some(0.0));
        assert!(
            dedicated_memory([(a, f64::NAN), (b, -1.0), ("_Total", 4.0)].into_iter()).is_none()
        );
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
        assert_eq!(gpu_percent(engines.into_iter()), Some(55.0));
    }

    #[test]
    fn gpu_ignores_what_it_cannot_read() {
        let engine = "pid_1_luid_0x0_0xA_phys_0_eng_0_engtype_3D";
        assert_eq!(gpu_percent([].into_iter()), None);
        assert_eq!(
            gpu_percent([("_Total", 9.0), (engine, f64::NAN), (engine, -1.0)].into_iter()),
            None
        );
        assert_eq!(gpu_percent([(engine, 0.0)].into_iter()), Some(0.0));
        assert_eq!(
            gpu_percent([(engine, 70.0), (engine, 70.0)].into_iter()),
            Some(100.0)
        );
    }
}
