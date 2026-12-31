//! Host hardware for the local support report. Do not include device names,
//! battery identifiers, board model or the serial numbers in /proc/cpuinfo.
use std::{fs, path::Path};

pub(super) fn system_report() -> Vec<String> {
    let mut lines = vec![format!(
        "Linux kernel={} desktop={} power_source={}",
        super::linux_kernel(),
        super::linux_desktop(),
        power(Path::new("/sys/class/power_supply")),
    )];
    if let Ok(cpu) = fs::read_to_string("/proc/cpuinfo") {
        if let Some(model) = processor(&cpu) {
            lines.push(format!("CPU={model}"));
        }
    }
    if let Ok(info) = fs::read_to_string("/proc/meminfo") {
        if let Some(line) = memory(&info) {
            lines.push(line);
        }
    }
    lines
}

fn field<'a>(info: &'a str, name: &str) -> Option<&'a str> {
    info.lines()
        .filter_map(|line| line.split_once(':'))
        .find_map(|(key, value)| (name == key.trim()).then(|| value.trim()))
}

fn processor(cpu: &str) -> Option<String> {
    if let Some(model) = field(cpu, "model name").or_else(|| field(cpu, "Processor")) {
        if !model.is_empty()
            && model.len() <= 128
            && model.bytes().all(|b| b == b' ' || b.is_ascii_graphic())
        {
            return Some(model.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    }
    // arm64 typically reports just two short hexadecimal codes.
    let hex = |name| u16::from_str_radix(field(cpu, name)?.strip_prefix("0x")?, 16).ok();
    Some(format!(
        "implementer={:#x} part={:#x}",
        hex("CPU implementer")?,
        hex("CPU part")?
    ))
}

fn memory(info: &str) -> Option<String> {
    let kb = |name| {
        field(info, name)?
            .strip_suffix(" kB")?
            .trim()
            .parse::<u64>()
            .ok()
    };
    let (total, available) = (kb("MemTotal")?, kb("MemAvailable")?);
    if total == 0 || available > total {
        return None;
    }
    Some(format!(
        "RAM total_mb={} available_mb={} load_percent={}",
        total / 1024,
        available / 1024,
        (total - available).checked_mul(100)? / total,
    ))
}

fn power(root: &Path) -> &'static str {
    let Ok(supplies) = fs::read_dir(root) else {
        return "unknown";
    };
    let mut discharging = false;
    for supply in supplies.flatten() {
        let read = |name| fs::read_to_string(supply.path().join(name)).unwrap_or_default();
        if read("scope").trim() == "Device" {
            continue;
        }
        match read("type").trim() {
            "Mains" | "USB" | "USB_C" | "USB_PD" if read("online").trim() == "1" => return "ac",
            "Battery" => match read("status").trim() {
                "Charging" => return "ac",
                "Discharging" => discharging = true,
                _ => {}
            },
            _ => {}
        }
    }
    if discharging {
        "battery"
    } else {
        "unknown"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_takes_only_the_cpu_model_and_memory_counts() {
        let intel = "model name\t: Intel(R)  Core(TM)  i7\nSerial: abc123\n";
        assert_eq!(processor(intel).as_deref(), Some("Intel(R) Core(TM) i7"));
        let arm = "CPU implementer : 0x61\nCPU part : 0x123\nSerial: private";
        assert_eq!(
            processor(arm).as_deref(),
            Some("implementer=0x61 part=0x123")
        );
        assert_eq!(processor("Hardware: board\nSerial: secret"), None);
        let info = "MemTotal:      8388608 kB\nMemAvailable:   2097152 kB";
        assert_eq!(
            memory(info).as_deref(),
            Some("RAM total_mb=8192 available_mb=2048 load_percent=75")
        );
        assert!(memory("MemTotal: 0 kB\nMemAvailable: 0 kB").is_none());
        assert!(memory("MemTotal: 3 kB\nMemAvailable: 5 kB").is_none());
        assert!(memory("MemTotal: 3 kB").is_none());
    }

    #[test]
    fn a_peripheral_battery_is_not_the_laptops_power_source() {
        let root = std::env::temp_dir().join(format!("em-supply-{:x}", getrandom::u64().unwrap()));
        fs::create_dir(&root).unwrap();
        let battery = root.join("battery");
        fs::create_dir(&battery).unwrap();
        fs::write(battery.join("type"), "Battery\n").unwrap();
        fs::write(battery.join("status"), "Discharging\n").unwrap();
        fs::write(battery.join("scope"), "Device\n").unwrap();
        assert_eq!(power(&root), "unknown");
        fs::write(battery.join("scope"), "System\n").unwrap();
        assert_eq!(power(&root), "battery");
        let ac = root.join("power");
        fs::create_dir(&ac).unwrap();
        fs::write(ac.join("type"), "Mains\n").unwrap();
        fs::write(ac.join("online"), "1\n").unwrap();
        assert_eq!(power(&root), "ac");
        fs::remove_dir_all(root).unwrap();
    }
}
