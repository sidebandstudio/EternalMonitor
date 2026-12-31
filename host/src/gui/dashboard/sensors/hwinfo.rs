//! HWiNFO's "Report value in Gadget" output: the sensors the person ticked
//! there, as text values in the registry (`Sensor0`, `Label0`, `Value0`,
//! `ValueRaw0`, ...). <https://docs.rainmeter.net/tips/hwinfo/>

use super::{Reading, Sample};
use std::collections::HashMap;

/// Slots looked at. HWiNFO leaves gaps, so a missing one is not the end.
const SLOTS: usize = 256;
/// HWiNFO writes every 2 s by default. When it crashes its last values stay.
const STALE_100NS: u64 = 30 * 10_000_000;

/// Whether the registry key was written recently. Both are FILETIMEs.
pub(super) fn is_fresh(written: u64, now: u64) -> bool {
    now.abs_diff(written) <= STALE_100NS
}

pub(super) struct Row {
    sensor: String,
    label: String,
    formatted: String,
    raw: String,
}

/// Every occupied slot. `value` looks a registry value up by name.
pub(super) fn rows(mut value: impl FnMut(&str) -> Option<String>) -> Vec<Row> {
    (0..SLOTS)
        .filter_map(|slot| {
            let sensor = value(&format!("Sensor{slot}"))?;
            let mut field = |name| value(&format!("{name}{slot}")).unwrap_or_default();
            Some(Row {
                sensor,
                label: field("Label"),
                formatted: field("Value"),
                raw: field("ValueRaw"),
            })
        })
        .collect()
}

pub(super) fn read(rows: &[Row], sample: &mut Sample) {
    if rows.is_empty() {
        sample.warnings.push(
            "HWiNFO reports no sensors. Turn on \"Report value in Gadget\" for the ones to show."
                .into(),
        );
        return;
    }
    let parsed: Vec<Reading> = rows.iter().filter_map(reading).collect();
    let mut ids = HashMap::<&str, usize>::new();
    for reading in &parsed {
        *ids.entry(&reading.id).or_default() += 1;
    }
    let mut labels = HashMap::<&str, usize>::new();
    let mut shown = 0;
    for reading in &parsed {
        // Two rows with one identity: no telling which is which.
        if ids[reading.id.as_str()] > 1 {
            continue;
        }
        let mut reading_shown = reading.clone();
        let same = labels.entry(&reading.label).or_default();
        *same += 1;
        if *same > 1 {
            reading_shown.label = format!("{} ({same})", reading.label);
        }
        sample.readings.push(reading_shown);
        shown += 1;
    }
    if shown < rows.len() {
        sample
            .warnings
            .push("Some HWiNFO sensors could not be read.".into());
    }
}

fn reading(row: &Row) -> Option<Reading> {
    let label = row.label.trim();
    if row.sensor.trim().is_empty() || label.is_empty() {
        return None;
    }
    let unit = unit(&row.formatted)?;
    Some(Reading {
        // Slots are renumbered whenever a sensor is ticked, and the sensor's
        // own name can hold a drive's serial number, so neither is shown.
        id: format!("hwinfo/{:016x}", hash(&[&row.sensor, label, unit])),
        label: shown_label(label),
        unit: unit.into(),
        value: raw_value(&row.raw)?,
        source: "HWiNFO",
    })
}

/// "4,198 MHz" is in MHz. `None` for words, such as "Yes".
fn unit(formatted: &str) -> Option<&str> {
    let formatted = formatted.trim();
    let digits = formatted.trim_start_matches(['-', '+']);
    if !digits.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let unit = digits
        .trim_start_matches(|c: char| {
            c.is_ascii_digit() || c.is_whitespace() || matches!(c, '.' | ',' | '\'' | '\u{2019}')
        })
        .trim_end();
    (unit.chars().count() <= 16 && !unit.contains(char::is_control)).then_some(unit)
}

/// Plain digits, with the decimal separator of the PC's region.
fn raw_value(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    let value = if raw.contains('.') {
        raw.parse::<f64>()
    } else {
        raw.replacen(',', ".", 1).parse::<f64>()
    };
    value.ok().filter(|value| value.is_finite())
}

/// People can rename sensors to anything; a path or a program is not shown.
fn shown_label(label: &str) -> String {
    if label.contains('\\') || label.to_ascii_lowercase().contains(".exe") {
        return "HWiNFO sensor".into();
    }
    label.chars().filter(|c| !c.is_control()).take(64).collect()
}

/// FNV-1a, which stays the same across launches and Rust versions.
fn hash(parts: &[&str]) -> u64 {
    let bytes = parts.iter().flat_map(|part| part.bytes().chain([0xff]));
    bytes.fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(slots: &[(usize, &str, &str, &str, &str)]) -> Sample {
        let mut values = HashMap::new();
        for (slot, sensor, label, formatted, raw) in slots {
            values.insert(format!("Sensor{slot}"), sensor.to_string());
            values.insert(format!("Label{slot}"), label.to_string());
            values.insert(format!("Value{slot}"), formatted.to_string());
            values.insert(format!("ValueRaw{slot}"), raw.to_string());
        }
        let mut sample = Sample::default();
        read(&rows(|name| values.get(name).cloned()), &mut sample);
        sample
    }

    #[test]
    fn reads_rows_across_gaps() {
        let sample = sample(&[
            (0, "CPU", "Core Clock", "4,198 MHz", "4198"),
            (7, "GPU", "GPU Temperature", "45.5 °C", "45.5"),
            (9, "GPU", "Load", "12,5 %", "12,5"),
        ]);
        let shown: Vec<_> = sample
            .readings
            .iter()
            .map(|r| (r.label.as_str(), r.unit.as_str(), r.value, r.source))
            .collect();
        assert_eq!(
            shown,
            [
                ("Core Clock", "MHz", 4198.0, "HWiNFO"),
                ("GPU Temperature", "°C", 45.5, "HWiNFO"),
                ("Load", "%", 12.5, "HWiNFO"),
            ]
        );
        assert!(sample.warnings.is_empty());
    }

    #[test]
    fn an_id_survives_renumbering() {
        let before = sample(&[(4, "Drive (SERIAL)", "Temperature", "40 °C", "40")]);
        let after = sample(&[(1, "Drive (SERIAL)", "Temperature", "41 °C", "41")]);
        assert_eq!(before.readings[0].id, after.readings[0].id);
        assert!(!format!("{:?}", before.readings).contains("SERIAL"));
    }

    #[test]
    fn same_labels_are_told_apart_and_same_sensors_withheld() {
        let twins = sample(&[
            (0, "Drive A", "Temperature", "40 °C", "40"),
            (1, "Drive B", "Temperature", "41 °C", "41"),
        ]);
        assert_eq!(twins.readings[1].label, "Temperature (2)");
        assert_ne!(twins.readings[0].id, twins.readings[1].id);

        let same = sample(&[
            (0, "Drive", "Temperature", "40 °C", "40"),
            (1, "Drive", "Temperature", "41 °C", "41"),
            (2, "Drive", "Activity", "1 %", "1"),
        ]);
        assert_eq!(same.readings.len(), 1);
        assert_eq!(same.warnings.len(), 1);
    }

    #[test]
    fn malformed_rows_give_a_warning_and_no_reading() {
        let sample = sample(&[
            (0, "CPU", "Throttling", "Yes", "1"),
            (1, "CPU", "Clock", "10 MHz", "nan"),
            (2, "CPU", "Clock", "10 MHz", "1,234,5"),
            (3, "CPU", "", "10 MHz", "10"),
            (4, "", "Clock", "10 MHz", "10"),
            (5, "CPU", "Clock", "", ""),
            (6, "CPU", "Clock", "1 waytoolongtobeaunit", "1"),
        ]);
        assert!(sample.readings.is_empty());
        assert_eq!(sample.warnings.len(), 1);
    }

    #[test]
    fn no_rows_and_slots_past_the_bound_say_how_to_add_one() {
        for sample in [
            sample(&[]),
            sample(&[(SLOTS, "CPU", "Clock", "1 MHz", "1")]),
        ] {
            assert!(sample.readings.is_empty());
            assert!(sample.warnings[0].contains("Report value in Gadget"));
        }
    }

    #[test]
    fn paths_and_programs_are_not_shown() {
        for label in [r"C:\Users\me", "Game.EXE load"] {
            assert_eq!(shown_label(label), "HWiNFO sensor");
        }
        assert_eq!(shown_label(&"a".repeat(100)).len(), 64);
    }

    #[test]
    fn old_and_future_writes_are_stale() {
        let now = 1_000 * 10_000_000;
        assert!(is_fresh(now, now));
        assert!(is_fresh(now - STALE_100NS, now));
        assert!(!is_fresh(now - STALE_100NS - 1, now));
        assert!(!is_fresh(now + STALE_100NS + 1, now));
    }
}
