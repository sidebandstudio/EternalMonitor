//! What the virtual display driver's own log says about one start, on
//! Windows 10 only.
//!
//! The bundled driver (VirtualDrivers Virtual-Display-Driver 24.12.24, which
//! the 25.05.03 Setup installs) writes `Logs\log_<date>.txt` beside its
//! settings file when `<logging>true</logging>` is in them. At its default
//! level it logs its start, the IddCx version Windows has, and the NTSTATUS
//! of a failed adapter or monitor setup. The host turns that on only on
//! Windows 10, where Windows usually adds no monitor for the running device
//! and the host can't tell why from outside the driver.
//!
//! Only fixed tokens and numbers leave this module: the driver's lines are
//! never logged, so no path or name in them reaches the host's log.

use std::path::{Path, PathBuf};

/// How much of the driver's log one start may add that is read: its start
/// writes about 2 KiB at the default level.
const MOST_READ: u64 = 64 * 1024;

/// The driver's log as it was just before an Enable: its newest file and
/// that file's length then.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mark {
    file: Option<PathBuf>,
    len: u64,
}

/// How the driver's adapter setup went, as its log says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The log says nothing about it.
    Unknown,
    /// Started and not finished by the time the log was read.
    Pending,
    Ok,
    /// `IddCxAdapterInitAsync` failed, with this NTSTATUS.
    InitFailed(u32),
    /// Windows reported a failed adapter setup to the driver
    /// (`EvtIddCxAdapterInitFinished`), with this NTSTATUS.
    FinishFailed(u32),
}

/// How the driver's monitor setup went, as its log says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Monitor {
    /// The driver never got to it.
    None,
    Created,
    /// `IddCxMonitorCreate` failed, with this NTSTATUS.
    CreateFailed(u32),
    /// `IddCxMonitorArrival` failed, with this NTSTATUS.
    ArrivalFailed(u32),
}

/// What one start added to the driver's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverLog {
    /// `found`, `missing` (no log file: logging off, or another settings
    /// folder), `unreadable`, `empty` (nothing new since the Enable), or
    /// `no_start` (new lines, but no driver start).
    pub read: &'static str,
    pub adapter: Step,
    pub monitor: Monitor,
    /// The IddCx version Windows reported to the driver, such as `0x1500`.
    pub iddcx: Option<u32>,
}

impl DriverLog {
    fn unread(read: &'static str) -> Self {
        Self {
            read,
            adapter: Step::Unknown,
            monitor: Monitor::None,
            iddcx: None,
        }
    }

    /// The log line's fields: `driver_log`, `adapter`, `adapter_status`,
    /// `monitor`, `monitor_status` and `iddcx`, each a token or a number.
    pub fn fields(&self) -> String {
        let (adapter, adapter_status) = match self.adapter {
            Step::Unknown => ("unknown", None),
            Step::Pending => ("pending", None),
            Step::Ok => ("ok", None),
            Step::InitFailed(status) => ("init_failed", Some(status)),
            Step::FinishFailed(status) => ("finish_failed", Some(status)),
        };
        let (monitor, monitor_status) = match self.monitor {
            Monitor::None => ("none", None),
            Monitor::Created => ("created", None),
            Monitor::CreateFailed(status) => ("create_failed", Some(status)),
            Monitor::ArrivalFailed(status) => ("arrival_failed", Some(status)),
        };
        let status =
            |status: Option<u32>| status.map_or("none".to_string(), |s| format!("0x{s:08x}"));
        format!(
            "driver_log={} adapter={adapter} adapter_status={} monitor={monitor} monitor_status={} \
             iddcx={}",
            self.read,
            status(adapter_status),
            status(monitor_status),
            self.iddcx
                .map_or("unknown".to_string(), |version| format!("0x{version:x}")),
        )
    }
}

/// The driver's log folder, beside the settings file at `settings`.
pub fn folder(settings: &Path) -> Option<PathBuf> {
    Some(settings.parent()?.join("Logs"))
}

/// The newest `log_*.txt` in `folder`, and its length.
fn newest(folder: &Path) -> Option<(PathBuf, u64)> {
    std::fs::read_dir(folder)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("log_") && name.ends_with(".txt")
        })
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file()
                .then(|| (meta.modified().ok(), entry.path(), meta.len()))
        })
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
        .map(|(_, path, len)| (path, len))
}

/// The driver's log in `folder` now, to read what an Enable adds after it.
pub fn mark(folder: &Path) -> Mark {
    match newest(folder) {
        Some((file, len)) => Mark {
            file: Some(file),
            len,
        },
        None => Mark::default(),
    }
}

/// What the driver logged in `folder` since `mark`: the rest of the marked
/// file, or the whole of a newer one (a new day). At most [`MOST_READ`], the
/// end of it.
pub fn read_since(folder: &Path, mark: &Mark) -> DriverLog {
    let Some((file, len)) = newest(folder) else {
        return DriverLog::unread("missing");
    };
    let from = if mark.file.as_ref() == Some(&file) && mark.len <= len {
        mark.len
    } else {
        0
    };
    let from = from.max(len.saturating_sub(MOST_READ));
    match read_from(&file, from) {
        Ok(text) => parse(&text),
        Err(_) => DriverLog::unread("unreadable"),
    }
}

fn read_from(file: &Path, from: u64) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(file)?;
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    file.take(MOST_READ).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The NTSTATUS after `label` on `line`: the driver writes it as a signed
/// decimal (`-1073741637`).
fn status_after(line: &str, label: &str) -> Option<u32> {
    let rest = &line[line.find(label)? + label.len()..];
    let number: String = rest
        .trim_start()
        .chars()
        .take_while(|c| *c == '-' || c.is_ascii_digit())
        .collect();
    number
        .parse::<i64>()
        .ok()
        .map(|status| status as i32 as u32)
}

/// What the driver's lines since an Enable say. The last of each kind
/// counts: a start after another in the same text is the one read.
pub fn parse(text: &str) -> DriverLog {
    let mut started = false;
    let mut any = false;
    let mut adapter = Step::Unknown;
    let mut monitor = Monitor::None;
    let mut iddcx = None;
    for line in text.lines() {
        any |= !line.trim().is_empty();
        if line.contains("] Driver Starting") {
            started = true;
            adapter = Step::Pending;
            monitor = Monitor::None;
        } else if let Some(at) = line.find("IDDCX Version: 0x") {
            let hex: String = line[at + "IDDCX Version: 0x".len()..]
                .chars()
                .take_while(char::is_ascii_hexdigit)
                .take(8)
                .collect();
            iddcx = u32::from_str_radix(&hex, 16).ok();
        } else if let Some(status) = status_after(line, "Failed to initialize adapter. Status:") {
            adapter = Step::InitFailed(status);
        } else if let Some(status) = status_after(line, "Adapter initialization failed. Status:") {
            adapter = Step::FinishFailed(status);
        } else if line.contains("Finished Setting up adapter.") {
            if adapter == Step::Pending || adapter == Step::Unknown {
                adapter = Step::Ok;
            }
        } else if let Some(status) = status_after(line, "Failed to create monitor. Status:") {
            monitor = Monitor::CreateFailed(status);
        } else if let Some(status) = status_after(line, "Failed to report monitor arrival. Status:")
        {
            monitor = Monitor::ArrivalFailed(status);
        } else if line.contains("Creating Monitor:") {
            monitor = Monitor::Created;
        }
    }
    let read = match (started, any) {
        (true, _) => "found",
        (false, true) => "no_start",
        (false, false) => "empty",
    };
    DriverLog {
        read,
        adapter,
        monitor,
        iddcx,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The driver's default-level lines for a start that worked, as
    /// 24.12.24's `Driver.cpp` writes them (debug lines are off).
    const WORKED: &str = "\
[2026-12-03 10:00:00] [INFO] Driver Starting
[2026-12-03 10:00:00] [INFO] VDD Path: C:\\VirtualDisplayDriver
[2026-12-03 10:00:00] [INFO] IDDCX Version: 0x1500
[2026-12-03 10:00:00] [PIPE] Starting Pipe
[2026-12-03 10:00:00] [INFO] Using vdd_settings.xml
[2026-12-03 10:00:00] [INFO] Loading GPU from vdd_settings.xml
[2026-12-03 10:00:01] [INFO] Applied Adapter configs.
[2026-12-03 10:00:01] [INFO] Creating Monitor: 1
[2026-12-03 10:00:01] [INFO] Finished Setting up adapter.
";

    #[test]
    fn a_start_that_worked_reads_as_set_up() {
        let log = parse(WORKED);
        assert_eq!(
            log,
            DriverLog {
                read: "found",
                adapter: Step::Ok,
                monitor: Monitor::Created,
                iddcx: Some(0x1500),
            }
        );
        assert_eq!(
            log.fields(),
            "driver_log=found adapter=ok adapter_status=none monitor=created \
             monitor_status=none iddcx=0x1500"
        );
    }

    /// Upstream #477 (Windows 10 1809): `Failed to initialize adapter.
    /// Status: -1073741637`, STATUS_NOT_SUPPORTED.
    #[test]
    fn a_failed_adapter_init_keeps_its_status() {
        let log = parse(
            "[2026-12-03 10:00:00] [INFO] Driver Starting\n\
             [2026-12-03 10:00:00] [INFO] IDDCX Version: 0x1300\n\
             [2026-12-03 10:00:00] [ERROR] Failed to initialize adapter. Status: -1073741637\n",
        );
        assert_eq!(log.adapter, Step::InitFailed(0xC000_00BB));
        assert_eq!(log.monitor, Monitor::None);
        assert!(log
            .fields()
            .contains("adapter=init_failed adapter_status=0xc00000bb"));
    }

    #[test]
    fn a_failed_adapter_finish_and_monitor_steps_keep_their_status() {
        let log = parse(
            "[x] [INFO] Driver Starting\n\
             [x] [ERROR] Adapter initialization failed. Status: -1071775735\n\
             [x] [INFO] Finished Setting up adapter.\n",
        );
        assert_eq!(log.adapter, Step::FinishFailed(-1071775735i32 as u32));
        let log = parse(
            "[x] [INFO] Driver Starting\n\
             [x] [INFO] Creating Monitor: 1\n\
             [x] [ERROR] Failed to report monitor arrival. Status: -1073741823\n",
        );
        assert_eq!(log.monitor, Monitor::ArrivalFailed(0xC000_0001));
        assert_eq!(log.adapter, Step::Pending, "never finished");
        let log =
            parse("[x] [INFO] Driver Starting\n[x] [ERROR] Failed to create monitor. Status: 5\n");
        assert_eq!(log.monitor, Monitor::CreateFailed(5));
    }

    /// The driver's host process stayed loaded, or nothing new was logged.
    #[test]
    fn lines_without_a_driver_start_say_so() {
        assert_eq!(parse("[x] [INFO] Creating Monitor: 1\n").read, "no_start");
        assert_eq!(parse("").read, "empty");
        assert_eq!(parse("").adapter, Step::Unknown);
    }

    /// Only what was added after the mark is read, and a new day's file is
    /// read whole.
    #[test]
    fn only_what_a_start_added_is_read() {
        let dir = std::env::temp_dir().join(format!("vdd-driver-log-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("log_2026-12-03.txt");
        std::fs::write(
            &file,
            "[x] [INFO] Driver Starting\n[x] [ERROR] Failed to initialize adapter. Status: 1\n",
        )
        .unwrap();
        let before = mark(&dir);
        assert_eq!(read_since(&dir, &before).read, "empty", "nothing new");
        let mut text = std::fs::read_to_string(&file).unwrap();
        text.push_str(WORKED);
        std::fs::write(&file, text).unwrap();
        assert_eq!(read_since(&dir, &before).adapter, Step::Ok);
        assert_eq!(
            read_since(&dir, &Mark::default()).adapter,
            Step::Ok,
            "last start"
        );
        assert_eq!(read_since(&dir.join("none"), &before).read, "missing");
        std::fs::remove_file(&file).unwrap();
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn the_folder_is_beside_the_settings() {
        assert_eq!(
            folder(Path::new("/vdd/vdd_settings.xml")),
            Some(PathBuf::from("/vdd/Logs"))
        );
    }
}
