//! The frame rate in RivaTuner Statistics Server's shared memory, as
//! RTSSSharedMemory.h in its SDK lays it out. Program names in there are
//! never read.

use super::{Reading, Sample, Warning};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Copies bytes at an offset, or says they are outside the mapping.
pub(super) type Read<'a> = &'a dyn Fn(usize, &mut [u8]) -> bool;

/// 'RTSS' as C writes it. 0xDEAD marks memory about to be freed.
const SIGNATURE: u32 = 0x5254_5353;
const SIGNATURE_CLOSING: u32 = 0xDEAD;
/// From this version the header names the last foreground app.
const FOREGROUND_VERSION: u32 = 0x0002_0010;
/// Up to and including dwFrames.
const ENTRY_MIN: usize = 280;
const ENTRY_MAX: usize = 1 << 20;
/// RTSS has 256.
const ENTRIES_MAX: usize = 1024;
/// RTSS measures about once a second.
const STALE: Duration = Duration::from_secs(3);
const PERIOD_MAX_MS: u32 = 10_000;

/// dwTime0, dwTime1 and dwFrames of one app.
type Frames = [u32; 3];

struct App {
    slot: u32,
    pid: u32,
    frames: Frames,
}

/// Remembers which apps are still drawing. An app that hangs or closes can
/// leave its last measurement behind, so one counts once it has changed.
#[derive(Default)]
pub(super) struct Tracker {
    seen: HashMap<(u32, u32), (Frames, Option<Instant>)>,
}

impl Tracker {
    pub(super) fn read(&mut self, memory: Read, now: Instant, sample: &mut Sample) {
        match self.fps(memory, now) {
            Ok(Some(value)) => sample.readings.extend([
                Reading {
                    id: "rtss/fps".into(),
                    label: "Frame rate".into(),
                    unit: "FPS".into(),
                    value,
                    source: "RTSS",
                },
                // The mean over RTSS's measurement period, not a per-frame
                // trace. Short stalls and one-percent lows cannot be inferred.
                Reading {
                    id: "rtss/frame-ms".into(),
                    label: "Avg frame time".into(),
                    unit: "ms".into(),
                    value: 1000.0 / value,
                    source: "RTSS",
                },
            ]),
            Ok(None) => {}
            Err(warning) => {
                sample.warnings.push(warning);
            }
        }
    }

    /// `None` while waiting for a second measurement.
    fn fps(&mut self, memory: Read, now: Instant) -> Result<Option<f64>, Warning> {
        let (apps, foreground) = match apps(memory) {
            Ok(found) => found,
            Err(warning) => {
                self.seen.clear();
                return Err(warning);
            }
        };
        let mut seen = HashMap::new();
        let mut waiting = false;
        let mut live = Vec::new();
        for app in &apps {
            let key = (app.slot, app.pid);
            let changed = match self.seen.get(&key) {
                Some((frames, changed)) if *frames == app.frames => *changed,
                Some(_) => Some(now),
                None => {
                    waiting = true;
                    None
                }
            };
            seen.insert(key, (app.frames, changed));
            if changed.is_some_and(|at| now.saturating_duration_since(at) < STALE) {
                live.push(app);
            }
        }
        self.seen = seen;

        let app = match foreground {
            Some(key) => live.into_iter().find(|app| (app.slot, app.pid) == key),
            None if live.len() > 1 => return Err(Warning::RtssAmbiguous),
            None => live.pop(),
        };
        match app {
            Some(app) => frame_rate(app.frames).map(Some).ok_or(Warning::RtssInvalid),
            None if waiting => Ok(None),
            None => Err(Warning::RtssIdle),
        }
    }
}

type Found = (Vec<App>, Option<(u32, u32)>);

/// The apps with a measurement, and the slot and process last in front.
fn apps(memory: Read) -> Result<Found, Warning> {
    const MALFORMED: Warning = Warning::RtssFormat;
    let [signature, version, entry_size, offset, count] = words(memory, 0).ok_or(MALFORMED)?;
    if signature == SIGNATURE_CLOSING || signature == 0 {
        return Err(Warning::RtssClosed);
    }
    let (entry_size, offset, count) = (entry_size as usize, offset as usize, count as usize);
    if signature != SIGNATURE
        || version >> 16 != 2
        || !(ENTRY_MIN..=ENTRY_MAX).contains(&entry_size)
        || offset < 36
        || count > ENTRIES_MAX
    {
        return Err(MALFORMED);
    }
    let foreground = if version >= FOREGROUND_VERSION {
        let [slot, pid] = words(memory, 64).ok_or(MALFORMED)?;
        (pid != 0).then_some((slot, pid))
    } else {
        None
    };
    let mut apps = Vec::new();
    for slot in 0..count {
        let entry = entry_size
            .checked_mul(slot)
            .and_then(|at| at.checked_add(offset))
            .ok_or(MALFORMED)?;
        let read = || {
            Some((
                words::<1>(memory, entry)?,
                words::<3>(memory, entry.checked_add(268)?)?,
            ))
        };
        let first = read().ok_or(MALFORMED)?;
        let ([pid], frames) = first;
        // Read twice: RTSS may be in the middle of writing it.
        if pid != 0 && frames[0] != 0 && read() == Some(first) {
            apps.push(App {
                slot: slot as u32,
                pid,
                frames,
            });
        }
    }
    Ok((apps, foreground))
}

/// The SDK's formula: 1000 * dwFrames / (dwTime1 - dwTime0).
fn frame_rate([start, end, frames]: Frames) -> Option<f64> {
    // The millisecond clock wraps after 49 days.
    let period = end.wrapping_sub(start);
    let fps = f64::from(frames) * 1000.0 / f64::from(period);
    (frames > 0 && (1..=PERIOD_MAX_MS).contains(&period) && fps <= 10_000.0).then_some(fps)
}

fn words<const N: usize>(memory: Read, offset: usize) -> Option<[u32; N]> {
    let mut words = [0; N];
    for (index, word) in words.iter_mut().enumerate() {
        let mut bytes = [0; 4];
        if !memory(offset.checked_add(index * 4)?, &mut bytes) {
            return None;
        }
        *word = u32::from_le_bytes(bytes);
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFSET: usize = 128;
    const ENTRY: usize = 400;

    fn put(memory: &mut [u8], at: usize, value: u32) {
        memory[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn header(version: u32, count: usize) -> Vec<u8> {
        let mut memory = vec![0; OFFSET + ENTRY * count];
        for (index, value) in [
            SIGNATURE,
            version,
            ENTRY as u32,
            OFFSET as u32,
            count as u32,
        ]
        .into_iter()
        .enumerate()
        {
            put(&mut memory, index * 4, value);
        }
        memory
    }

    fn app(memory: &mut [u8], slot: usize, pid: u32, frames: Frames) {
        let entry = OFFSET + ENTRY * slot;
        put(memory, entry, pid);
        memory[entry + 4..entry + 14].copy_from_slice(b"secret.exe");
        for (index, value) in frames.into_iter().enumerate() {
            put(memory, entry + 268 + index * 4, value);
        }
    }

    fn foreground(memory: &mut [u8], slot: u32, pid: u32) {
        put(memory, 64, slot);
        put(memory, 68, pid);
    }

    fn fps(tracker: &mut Tracker, memory: &[u8], now: Instant) -> Result<Option<f64>, Warning> {
        tracker.fps(&|at, out| copy(memory, at, out), now)
    }

    fn copy(memory: &[u8], at: usize, out: &mut [u8]) -> bool {
        let Some(bytes) = at
            .checked_add(out.len())
            .and_then(|end| memory.get(at..end))
        else {
            return false;
        };
        out.copy_from_slice(bytes);
        true
    }

    #[test]
    fn the_app_in_front_gives_the_frame_rate() {
        let mut memory = header(FOREGROUND_VERSION, 3);
        foreground(&mut memory, 2, 20);
        app(&mut memory, 0, 10, [1000, 2000, 30]);
        app(&mut memory, 2, 20, [1000, 2000, 60]);
        let (mut tracker, now) = (Tracker::default(), Instant::now());
        assert_eq!(fps(&mut tracker, &memory, now), Ok(None));
        app(&mut memory, 0, 10, [2000, 3000, 30]);
        app(&mut memory, 2, 20, [2000, 3000, 120]);

        let mut sample = Sample::default();
        tracker.read(&|at, out| copy(&memory, at, out), now, &mut sample);
        assert_eq!(sample.readings[0].value, 120.0);
        assert_eq!(sample.readings[0].id, "rtss/fps");
        assert_eq!(sample.readings[1].id, "rtss/frame-ms");
        assert_eq!(sample.readings[1].unit, "ms");
        assert!((sample.readings[1].value - 8.33333).abs() < 0.00001);
        assert!(!format!("{sample:?}").contains("secret"));
    }

    #[test]
    fn a_measurement_that_stops_changing_goes_stale() {
        let mut memory = header(FOREGROUND_VERSION, 1);
        foreground(&mut memory, 0, 7);
        app(&mut memory, 0, 7, [1000, 2000, 60]);
        let (mut tracker, start) = (Tracker::default(), Instant::now());
        // Left behind by an app that is gone: never shown.
        assert_eq!(fps(&mut tracker, &memory, start), Ok(None));
        assert!(fps(&mut tracker, &memory, start).is_err());

        app(&mut memory, 0, 7, [2000, 3000, 60]);
        assert_eq!(fps(&mut tracker, &memory, start), Ok(Some(60.0)));
        let soon = start + Duration::from_secs(1);
        assert_eq!(fps(&mut tracker, &memory, soon), Ok(Some(60.0)));
        assert!(fps(&mut tracker, &memory, start + STALE).is_err());
    }

    #[test]
    fn a_reused_slot_starts_over() {
        let mut memory = header(FOREGROUND_VERSION, 1);
        foreground(&mut memory, 0, 7);
        app(&mut memory, 0, 7, [1000, 2000, 60]);
        let (mut tracker, now) = (Tracker::default(), Instant::now());
        assert_eq!(fps(&mut tracker, &memory, now), Ok(None));
        foreground(&mut memory, 0, 8);
        app(&mut memory, 0, 8, [2000, 3000, 60]);
        assert_eq!(fps(&mut tracker, &memory, now), Ok(None));
    }

    #[test]
    fn without_a_foreground_app_only_a_lone_one_counts() {
        let mut memory = header(0x0002_0000, 2);
        let (mut tracker, now) = (Tracker::default(), Instant::now());
        app(&mut memory, 0, 1, [1000, 2000, 30]);
        assert_eq!(fps(&mut tracker, &memory, now), Ok(None));
        app(&mut memory, 0, 1, [2000, 3000, 30]);
        app(&mut memory, 1, 2, [2000, 3000, 60]);
        assert_eq!(fps(&mut tracker, &memory, now), Ok(Some(30.0)));
        app(&mut memory, 1, 2, [3000, 4000, 60]);
        assert!(fps(&mut tracker, &memory, now).is_err());
    }

    #[test]
    fn malformed_memory_is_refused() {
        let good = header(FOREGROUND_VERSION, 1);
        let broken = |at, value| {
            let mut memory = good.clone();
            put(&mut memory, at, value);
            memory
        };
        for memory in [
            Vec::new(),
            good[..18].to_vec(),
            good[..good.len() - ENTRY].to_vec(),
            broken(0, SIGNATURE_CLOSING),
            broken(0, 0),
            broken(0, 0x1234),
            broken(4, 0x0001_0003),
            broken(4, 0x0003_0000),
            broken(8, ENTRY_MIN as u32 - 1),
            broken(8, u32::MAX),
            broken(12, 0),
            broken(12, u32::MAX),
            broken(16, u32::MAX),
            broken(16, 2),
        ] {
            assert!(fps(&mut Tracker::default(), &memory, Instant::now()).is_err());
        }
    }

    #[test]
    fn a_torn_measurement_is_skipped() {
        let mut memory = header(FOREGROUND_VERSION, 1);
        app(&mut memory, 0, 7, [1000, 2000, 60]);
        let reads = std::cell::Cell::new(0);
        let (apps, _) = apps(&|at, out| {
            let read = copy(&memory, at, out);
            if at == OFFSET + 276 {
                out[0] += reads.replace(reads.get() + 1);
            }
            read
        })
        .unwrap();
        assert_eq!(reads.get(), 2);
        assert!(apps.is_empty());
    }

    #[test]
    fn frame_rates_are_checked() {
        assert_eq!(frame_rate([1000, 1500, 30]), Some(60.0));
        assert_eq!(frame_rate([u32::MAX - 499, 500, 60]), Some(60.0));
        assert_eq!(frame_rate([1000, 1000, 60]), None);
        assert_eq!(frame_rate([2000, 1000, 60]), None);
        assert_eq!(frame_rate([1000, 2000, 0]), None);
        assert_eq!(frame_rate([1000, 1001, 5000]), None);
    }
}
