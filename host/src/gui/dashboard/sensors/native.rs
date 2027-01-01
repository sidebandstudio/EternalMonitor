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
