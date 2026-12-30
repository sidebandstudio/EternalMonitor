//! What the virtual display driver's own log says about one start, on
//! Windows 10 only.
//!
//! VirtualDrivers Virtual-Display-Driver (the bundled 24.12.24 and the
//! separately installed 26.12.3) writes `Logs\log_<date>.txt`
//! in its folder (`VDDPATH`, else `C:\VirtualDisplayDriver`) when its
//! settings say `<logging>true</logging>`. At that default level it logs its
//! start, the IddCx version Windows has, and the NTSTATUS of a failed adapter
//! or monitor setup; the monitor's success lines are debug lines (26.12.3 has
//! none), so at this level a monitor setup with no failure line reads as
//! attempted. The host turns the log on only for a Windows 10 start, where
//! Windows usually adds no monitor for the running device and the host can't
//! tell why from outside the driver.
//!
//! Only fixed tokens and numbers leave this module: the driver's lines are
//! never logged, so no path or name in them reaches the host's log.

use std::path::{Path, PathBuf};

/// How much of the driver's log one start may add that is read: its start
/// writes about 2 KiB at the default level.
const MOST_READ: u64 = 64 * 1024;

/// How many folder entries are looked at for the newest log file. The
/// driver writes one file a day.
const MOST_ENTRIES: usize = 512;

/// The driver's log as it was just before an Enable: its newest file and
/// that file's length then.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mark {
    file: Option<PathBuf>,
    len: u64,
    /// The folder couldn't be read then: what is there later may be from
    /// any start, so none of it is read as this one's.
    unreadable: bool,
    /// Some entries couldn't be read then, or there were more than the
    /// cap: a file hidden then may be the one found later.
    partial: bool,
}

/// An NTSTATUS from the driver's log, or a number that isn't one: the
/// driver writes it as a signed 32-bit decimal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Code(u32),
    Unparsed,
}

/// How the driver's adapter setup went, as its log says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The log says nothing about it.
    Unknown,
    /// Started and not finished by the time the log was read.
    Pending,
    Ok,
    /// `IddCxAdapterInitAsync` failed.
    InitFailed(Status),
    /// Windows reported a failed adapter setup to the driver
    /// (`EvtIddCxAdapterInitFinished`).
    FinishFailed(Status),
}

/// How the driver's monitor setup went, as its log says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Monitor {
    /// The driver never got to it.
    None,
    /// It began, and no failure was logged: `Creating Monitor:`, or for
    /// 26.12.3, which doesn't say, the adapter step that ends after it.
    Attempted,
    /// The driver's own success line after `IddCxMonitorCreate`, a debug
    /// line.
    Created,
    /// `IddCxMonitorCreate` failed.
    CreateFailed(Status),
    /// `IddCxMonitorArrival` failed.
    ArrivalFailed(Status),
    /// One of the two failed. 26.12.3 doesn't say which.
    ReportFailed(Status),
}

/// What one start added to the driver's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverLog {
    /// `found`, `missing` (no log folder or file: logging off, or another
    /// folder), `unreadable` (it exists, and couldn't be read), `empty`
    /// (nothing new since the Enable), or `no_start` (new lines, but no
    /// driver start), `partial` (read from the newest file found, while
    /// some entries or their details couldn't be read, or there were more
    /// than the cap), `unreadable_before` (the folder couldn't be read
    /// before the Enable, so nothing after is taken for this start's),
    /// `no_mark` (the pre-Enable mark hadn't finished when the read began,
    /// so nothing is parsed) or `busy` (the helper still ran an earlier
    /// job, so nothing was read); or `not_written`:
    /// the host left the settings file to the user's modes, or couldn't
    /// write it, so it didn't turn the log on for the start.
    pub read: &'static str,
    pub adapter: Step,
    pub monitor: Monitor,
    /// The IddCx version Windows reported to the driver, such as `0x1500`.
    pub iddcx: Option<u32>,
}

impl DriverLog {
    /// Nothing read, for this reason (`vdd_log`).
    pub fn unread(read: &'static str) -> Self {
        Self {
            read,
            adapter: Step::Unknown,
            monitor: Monitor::None,
            iddcx: None,
        }
    }

    /// The log line's fields, each a token or a number, under keys that no
    /// other line uses: `vdd_log`, `vdd_log_adapter`,
    /// `vdd_log_adapter_status`, `vdd_log_monitor`, `vdd_log_monitor_status`
    /// and `vdd_log_iddcx`.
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
            Monitor::Attempted => ("attempted", None),
            Monitor::Created => ("created", None),
            Monitor::CreateFailed(status) => ("create_failed", Some(status)),
            Monitor::ArrivalFailed(status) => ("arrival_failed", Some(status)),
            Monitor::ReportFailed(status) => ("report_failed", Some(status)),
        };
        let status = |status: Option<Status>| match status {
            None => "none".to_string(),
            Some(Status::Unparsed) => "unparsed".to_string(),
            Some(Status::Code(code)) => format!("0x{code:08x}"),
        };
        format!(
            "vdd_log={} vdd_log_adapter={adapter} vdd_log_adapter_status={} \
             vdd_log_monitor={monitor} vdd_log_monitor_status={} vdd_log_iddcx={}",
            self.read,
            status(adapter_status),
            status(monitor_status),
            self.iddcx
                .map_or("unknown".to_string(), |version| format!("0x{version:x}")),
        )
    }
}

/// The driver's log folder, in its folder.
pub fn folder_in(driver_folder: &Path) -> PathBuf {
    driver_folder.join("Logs")
}

/// Why the newest log file can't be named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoFile {
    Missing,
    Unreadable,
}

impl NoFile {
    fn of(error: &std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::NotFound {
            Self::Missing
        } else {
            Self::Unreadable
        }
    }
}

/// The newest `log_*.txt` among the first [`MOST_ENTRIES`] in `folder`, and
/// its length.
/// With none found, it is missing, unless an entry or its details couldn't
/// be read: then it may be there, and is unreadable.
/// Found with an entry or its details unread, it is `partial`: a newer
/// file may be among those.
fn newest(folder: &Path) -> Result<(PathBuf, u64, bool), NoFile> {
    let entries = std::fs::read_dir(folder).map_err(|error| NoFile::of(&error))?;
    let mut failed = false;
    let mut best: Option<(Option<std::time::SystemTime>, PathBuf, u64)> = None;
    for (seen, entry) in entries.enumerate() {
        // Past the cap: a newer file may be among those not looked at.
        if seen == MOST_ENTRIES {
            failed = true;
            break;
        }
        let Ok(entry) = entry else {
            failed = true;
            continue;
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with("log_") && name.ends_with(".txt")) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            failed = true;
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().ok();
        failed |= modified.is_none();
        let candidate = (modified, entry.path(), meta.len());
        if best
            .as_ref()
            .is_none_or(|b| (&candidate.0, &candidate.1) > (&b.0, &b.1))
        {
            best = Some(candidate);
        }
    }
    match best {
        Some((_, path, len)) => Ok((path, len, failed)),
        None if failed => Err(NoFile::Unreadable),
        None => Err(NoFile::Missing),
    }
}

/// The one thread at a time that touches the driver's log folder, which
/// may sit on a stalled disk or a share. A job that hangs keeps it busy,
/// and every later job is turned away rather than queued, so hangs never
/// pile up threads.
pub struct Helper {
    busy: std::sync::atomic::AtomicBool,
    /// Its threads running now, and the most at once, for tests.
    running: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
}

/// The process's helper.
pub static HELPER: Helper = Helper::new();

impl Helper {
    pub const fn new() -> Self {
        Self {
            busy: std::sync::atomic::AtomicBool::new(false),
            running: std::sync::atomic::AtomicUsize::new(0),
            peak: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Run `work` on the helper's thread, unless it is busy. False when it
    /// didn't run.
    pub fn start(&'static self, work: impl FnOnce() + Send + 'static) -> bool {
        self.run(work, |()| {})
    }

    // A completed mark can immediately be followed by its read. Let go of
    // the disk worker before publishing the result to the display worker.
    fn run<T>(
        &'static self,
        work: impl FnOnce() -> T + Send + 'static,
        publish: impl FnOnce(T) + Send + 'static,
    ) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        if self.busy.swap(true, SeqCst) {
            return false;
        }
        let spawned = std::thread::Builder::new()
            .name("vdd-driver-log".into())
            .spawn(move || {
                let running = self.running.fetch_add(1, SeqCst) + 1;
                self.peak.fetch_max(running, SeqCst);
                let result = work();
                self.running.fetch_sub(1, SeqCst);
                self.busy.store(false, SeqCst);
                publish(result);
            });
        if spawned.is_err() {
            self.busy.store(false, SeqCst);
            return false;
        }
        true
    }

    /// The most of its threads that ran at once.
    pub fn peak(&self) -> usize {
        self.peak.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Default for Helper {
    fn default() -> Self {
        Self::new()
    }
}

/// The mark for a start, sent to the [`Helper`] without waiting for it: the
/// display worker goes straight on to its Enable. The read after the start
/// uses it only if it finished by then.
pub struct PendingMark(Option<std::sync::Arc<std::sync::Mutex<Option<Option<Mark>>>>>);

impl PendingMark {
    /// `scan` on `helper`, for later; None from it: the folder is unknown.
    pub fn dispatch(
        helper: &'static Helper,
        scan: impl FnOnce() -> Option<Mark> + Send + 'static,
    ) -> Self {
        let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
        let done = std::sync::Arc::clone(&slot);
        let started = helper.run(scan, move |mark| {
            *done
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(mark);
        });
        Self(started.then_some(slot))
    }

    /// The mark, or why there is none to read from (`vdd_log`): `busy` (the
    /// helper still ran an earlier job, so it never started), `no_mark`
    /// (it hadn't finished), `unreadable` (the folder is unknown).
    pub fn take(self) -> Result<Mark, &'static str> {
        let Some(slot) = self.0 else {
            return Err("busy");
        };
        let mark = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        match mark {
            None => Err("no_mark"),
            Some(None) => Err("unreadable"),
            Some(Some(mark)) => Ok(mark),
        }
    }
}

/// The driver's log in `folder` now, to read what an Enable adds after it.
pub fn mark(folder: &Path) -> Mark {
    match newest(folder) {
        Ok((file, len, partial)) => Mark {
            file: Some(file),
            len,
            unreadable: false,
            partial,
        },
        Err(NoFile::Missing) => Mark::default(),
        Err(NoFile::Unreadable) => Mark {
            unreadable: true,
            ..Mark::default()
        },
    }
}

/// What the driver logged in `folder` since `mark`: the rest of the marked
/// file, or the whole of a newer one (a new day). At most [`MOST_READ`], the
/// end of it, and only whole lines.
pub fn read_since(folder: &Path, mark: &Mark) -> DriverLog {
    if mark.unreadable {
        return DriverLog::unread("unreadable_before");
    }
    let (file, len, partial) = match newest(folder) {
        Ok((file, len, partial)) => {
            // A file other than the marked one, after a scan that may have
            // missed it: it may be an older start's.
            if mark.partial && mark.file.as_ref() != Some(&file) {
                return DriverLog::unread("partial");
            }
            (file, len, partial || mark.partial)
        }
        Err(NoFile::Missing) => return DriverLog::unread("missing"),
        Err(NoFile::Unreadable) => return DriverLog::unread("unreadable"),
    };
    let start = if mark.file.as_ref() == Some(&file) && mark.len <= len {
        mark.len
    } else {
        0
    };
    let from = start.max(len.saturating_sub(MOST_READ));
    // From inside a line (the end of the file was mid-line at the mark, or
    // the read is cut to its end): the rest of that line is not a line.
    let read = match read_from(&file, from.saturating_sub(1), len) {
        Ok(bytes) if from == 0 => parse(&whole_lines(&String::from_utf8_lossy(&bytes), false)),
        Ok(bytes) => {
            let mid_line = bytes.first() != Some(&b'\n');
            let text = String::from_utf8_lossy(bytes.get(1..).unwrap_or_default());
            parse(&whole_lines(&text, mid_line))
        }
        Err(error) => DriverLog::unread(match NoFile::of(&error) {
            NoFile::Missing => "missing",
            NoFile::Unreadable => "unreadable",
        }),
    };
    if partial {
        DriverLog {
            read: "partial",
            ..read
        }
    } else {
        read
    }
}

fn read_from(file: &Path, from: u64, end: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(file)?;
    file.seek(SeekFrom::Start(from))?;
    let mut bytes = Vec::new();
    // Opening a log on a slow volume can take longer than a whole start.
    // Never attribute lines appended after the scan to this attempt.
    file.take(end.saturating_sub(from).min(MOST_READ + 1))
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// `text` without a line still being written at its end and, when the read
/// began inside a line (`cut`), without that line's end at its start.
fn whole_lines(text: &str, cut: bool) -> String {
    let text = match text.rfind('\n') {
        Some(end) => &text[..=end],
        None => "",
    };
    let text = if cut {
        text.find('\n').map_or("", |start| &text[start + 1..])
    } else {
        text
    };
    text.to_string()
}

/// The NTSTATUS after `label` on `line`, when `label` is there.
fn status_after(line: &str, label: &str) -> Option<Status> {
    let rest = &line[line.find(label)? + label.len()..];
    let number = rest.trim();
    Some(match number.parse::<i32>() {
        Ok(status) => Status::Code(status as u32),
        Err(_) => Status::Unparsed,
    })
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
            iddcx = None;
            adapter = Step::Pending;
            monitor = Monitor::None;
        } else if let Some(at) = line.find("IDDCX Version: 0x") {
            let hex = line[at + "IDDCX Version: 0x".len()..].trim();
            iddcx = (hex.len() <= 8)
                .then(|| u32::from_str_radix(hex, 16).ok())
                .flatten();
        } else if let Some(status) = status_after(line, "Failed to initialize adapter. Status:") {
            adapter = Step::InitFailed(status);
        } else if let Some(status) = status_after(line, "Adapter initialization failed. Status:") {
            adapter = Step::FinishFailed(status);
        } else if line.contains("Finished Setting up adapter.") {
            if matches!(adapter, Step::Pending | Step::Unknown) {
                adapter = Step::Ok;
                // Both drivers set the monitor up before they say this.
                if started && monitor == Monitor::None {
                    monitor = Monitor::Attempted;
                }
            }
        } else if let Some(status) = status_after(line, "Failed to create monitor. Status:") {
            monitor = Monitor::CreateFailed(status);
        } else if let Some(status) = status_after(line, "Failed to report monitor arrival. Status:")
        {
            monitor = Monitor::ArrivalFailed(status);
        } else if let Some(status) = status_after(
            line,
            "Could not report the virtual monitor to Windows. Status:",
        ) {
            monitor = Monitor::ReportFailed(status);
        } else if line.contains("Monitor created successfully.") {
            if monitor == Monitor::Attempted {
                monitor = Monitor::Created;
            }
        } else if line.contains("Creating Monitor:") {
            monitor = Monitor::Attempted;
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

    /// A start that worked, at the default level, as 24.12.24's `vddlog`
    /// writes it: `[%Y-%m-%d %X] [TYPE] message`. It opens the file in text
    /// mode ("a"), so each line ends in CRLF on Windows: see [`crlf`].
    const WORKED: &str = "\
[2026-12-03 10:00:00] [INFO] Driver Starting
[2026-12-03 10:00:00] [INFO] VDD Path: C:\\VirtualDisplayDriver
[2026-12-03 10:00:00] [INFO] IDDCX Version: 0x1500
[2026-12-03 10:00:00] [PIPE] Starting Pipe
[2026-12-03 10:00:00] [PIPE] Pipe created
[2026-12-03 10:00:00] [INFO] Using vdd_settings.xml
[2026-12-03 10:00:00] [INFO] Loading GPU from vdd_settings.xml
[2026-12-03 10:00:01] [INFO] Applied Adapter configs.
[2026-12-03 10:00:01] [INFO] Creating Monitor: 1
[2026-12-03 10:00:01] [INFO] Finished Setting up adapter.
";

    /// `text` with the line ends the driver writes on Windows.
    fn crlf(text: &str) -> String {
        text.replace('\n', "\r\n")
    }

    #[test]
    fn a_start_that_worked_reads_as_set_up_and_its_monitor_as_attempted() {
        assert_eq!(parse(&crlf(WORKED)), parse(WORKED));
        let log = parse(&crlf(WORKED));
        assert_eq!(
            log,
            DriverLog {
                read: "found",
                adapter: Step::Ok,
                monitor: Monitor::Attempted,
                iddcx: Some(0x1500),
            }
        );
        assert_eq!(
            log.fields(),
            "vdd_log=found vdd_log_adapter=ok vdd_log_adapter_status=none \
             vdd_log_monitor=attempted vdd_log_monitor_status=none vdd_log_iddcx=0x1500"
        );
    }

    /// The lines of a start of 26.12.3 on a PC, at the default level,
    /// without the settings it lists before it and its self-check, whose
    /// messages run over several lines.
    const WORKED_26: &str = "\
[2026-12-21 18:41:58] [INFO] HardwareCursor is enabled.
[2026-12-21 18:41:58] [INFO] Driver Starting
[2026-12-21 18:41:58] [INFO] VDD Path: C:\\VirtualDisplayDriver
[2026-12-21 18:41:58] [INFO] IDDCX Version: 0x10c00
[2026-12-21 18:41:58] [INFO] Using vdd_settings.xml
[2026-12-21 18:41:58] [INFO] === VALIDATION SUMMARY ===
  Total Issues Found: 2
  Configuration Valid: Yes
[2026-12-21 18:41:58] [ERROR] Phase 5 integration completed with errors
[2026-12-21 18:41:58] [INFO] Using hardcoded edid
[2026-12-21 18:41:59] [INFO] Applied Adapter configs.
[2026-12-21 18:41:59] [INFO] Finished Setting up adapter.
";

    #[test]
    fn a_26_12_3_start_reads_as_the_older_driver_does() {
        let log = parse(&crlf(WORKED_26));
        assert_eq!(log.adapter, Step::Ok);
        assert_eq!(log.monitor, Monitor::Attempted);
        assert_eq!((log.read, log.iddcx), ("found", Some(0x10c00)));
        let failed = WORKED_26.replace(
            "[2026-12-21 18:41:59] [INFO] Finished",
            "[2026-12-21 18:41:59] [ERROR] Could not report the virtual monitor to Windows. \
             Status: -1073741823\n[2026-12-21 18:41:59] [INFO] Finished",
        );
        let log = parse(&failed);
        assert_eq!(
            log.monitor,
            Monitor::ReportFailed(Status::Code(0xC000_0001))
        );
        assert!(log
            .fields()
            .contains("vdd_log_monitor=report_failed vdd_log_monitor_status=0xc0000001"));
    }

    #[test]
    fn incomplete_starts_cannot_borrow_a_previous_drivers_details() {
        let log = parse(&format!("{WORKED_26}[x] [INFO] Driver Starting\n"));
        assert_eq!((log.iddcx, log.monitor), (None, Monitor::None));
        let tail = parse("[x] [INFO] Finished Setting up adapter.\n");
        assert_eq!((tail.read, tail.monitor), ("no_start", Monitor::None));
    }

    /// The older driver's log read between two lines of its start: the
    /// monitor was not begun yet.
    #[test]
    fn a_log_that_ends_before_the_monitor_step_names_no_attempt() {
        let before = WORKED.split("[2026-12-03 10:00:01] [INFO] Creating").next();
        let log = parse(before.unwrap());
        assert_eq!((log.adapter, log.monitor), (Step::Pending, Monitor::None));
    }

    /// With debug lines on, the driver's own success line counts.
    #[test]
    fn only_the_drivers_success_line_reads_as_created() {
        let text = format!("{WORKED}[2026-12-03 10:00:01] [DEBUG] Monitor created successfully.\n");
        // The success line comes after "Creating Monitor:" in the driver.
        let text = text.replace(
            "[2026-12-03 10:00:01] [INFO] Finished Setting up adapter.\n",
            "",
        ) + "[2026-12-03 10:00:01] [INFO] Finished Setting up adapter.\n";
        assert_eq!(parse(&text).monitor, Monitor::Created);
        assert_eq!(
            parse("[x] [DEBUG] Monitor created successfully.\n").monitor,
            Monitor::None,
            "without the attempt before it"
        );
    }

    /// The line upstream #477 (Windows 10 1809) posted, as posted: its
    /// number is out of range for an NTSTATUS, so it is not read as one.
    #[test]
    fn an_out_of_range_status_is_unparsed_not_wrapped() {
        let log = parse(&crlf(
            "[2026-03-19 09:12:44] [INFO] Driver Starting\n\
             [2026-03-19 09:12:44] [ERROR] Failed to initialize adapter. Status: -10737414637\n",
        ));
        assert_eq!(log.adapter, Step::InitFailed(Status::Unparsed));
        assert!(log
            .fields()
            .contains("vdd_log_adapter=init_failed vdd_log_adapter_status=unparsed"));
        // STATUS_NOT_SUPPORTED, as the driver writes an NTSTATUS.
        let log = parse("[x] [ERROR] Failed to initialize adapter. Status: -1073741637\n");
        assert_eq!(log.adapter, Step::InitFailed(Status::Code(0xC000_00BB)));
        // i32 bounds, and text after the number.
        let log = parse("[x] [ERROR] Failed to initialize adapter. Status: 2147483648\n");
        assert_eq!(log.adapter, Step::InitFailed(Status::Unparsed));
        let log = parse("[x] [ERROR] Failed to initialize adapter. Status: -5 x\n");
        assert_eq!(log.adapter, Step::InitFailed(Status::Unparsed));
    }

    #[test]
    fn a_failed_finish_and_monitor_steps_keep_their_status() {
        let log = parse(
            "[x] [INFO] Driver Starting\n\
             [x] [ERROR] Adapter initialization failed. Status: -1071775735\n\
             [x] [INFO] Finished Setting up adapter.\n",
        );
        assert_eq!(
            log.adapter,
            Step::FinishFailed(Status::Code(-1071775735i32 as u32))
        );
        let log = parse(
            "[x] [INFO] Driver Starting\n\
             [x] [INFO] Applied Adapter configs.\n\
             [x] [INFO] Creating Monitor: 1\n\
             [x] [ERROR] Failed to report monitor arrival. Status: -1073741823\n",
        );
        assert_eq!(
            log.monitor,
            Monitor::ArrivalFailed(Status::Code(0xC000_0001))
        );
        assert_eq!(log.adapter, Step::Pending, "never finished");
        let log = parse(
            "[x] [INFO] Driver Starting\n[x] [INFO] Creating Monitor: 1\n\
             [x] [ERROR] Failed to create monitor. Status: -1073741670\n",
        );
        assert_eq!(
            log.monitor,
            Monitor::CreateFailed(Status::Code(0xC000_009A))
        );
    }

    /// The driver's host process stayed loaded, or nothing new was logged.
    #[test]
    fn lines_without_a_driver_start_say_so() {
        assert_eq!(parse("[x] [INFO] Creating Monitor: 1\n").read, "no_start");
        assert_eq!(parse("").read, "empty");
        assert_eq!(parse("").adapter, Step::Unknown);
        assert_eq!(parse("[x] [INFO] IDDCX Version: 0x1500ZZ\n").iddcx, None);
    }

    #[test]
    fn only_whole_lines_are_read() {
        assert_eq!(whole_lines("a\nb\npart", false), "a\nb\n");
        assert_eq!(whole_lines("rt\nb\nc\n", true), "b\nc\n");
        assert_eq!(whole_lines("no end", false), "");
        assert_eq!(whole_lines("cut\n", true), "");
    }

    fn temp_folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Only what was added after the mark is read, a line still being
    /// written is left for later, and a new day's file is read whole.
    #[test]
    fn only_what_a_start_added_is_read() {
        let dir = temp_folder("vdd-driver-log");
        let file = dir.join("log_2026-12-03.txt");
        std::fs::write(
            &file,
            "[x] [INFO] Driver Starting\n[x] [ERROR] Failed to initialize adapter. Status: 1\n",
        )
        .unwrap();
        let before = mark(&dir);
        assert_eq!(read_since(&dir, &before).read, "empty", "nothing new");
        let mut text = std::fs::read_to_string(&file).unwrap();
        text.push_str(&crlf(WORKED));
        text.push_str("[x] [ERROR] Failed to initialize adap");
        std::fs::write(&file, text).unwrap();
        assert_eq!(read_since(&dir, &before).adapter, Step::Ok, "half a line");
        assert_eq!(
            read_since(&dir, &Mark::default()).adapter,
            Step::Ok,
            "the last start"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A mark taken while the driver was writing a line: the rest of that
    /// line is not read as a line of its own, even when it reads like one.
    #[test]
    fn a_mark_inside_a_line_skips_that_line() {
        let dir = temp_folder("vdd-driver-log-mid-line");
        let file = dir.join("log_2026-12-03.txt");
        let half = "[2026-12-03 10:00:00] [ERROR] Earlier: ";
        std::fs::write(&file, half).unwrap();
        let before = mark(&dir);
        let rest = "Failed to initialize adapter. Status: -1073741637\r\n";
        std::fs::write(&file, format!("{half}{rest}")).unwrap();
        assert_eq!(read_since(&dir, &before).read, "empty");
        assert_eq!(read_since(&dir, &before).adapter, Step::Unknown);
        // A mark at a line's end reads the next line whole.
        let at_end = mark(&dir);
        std::fs::write(&file, format!("{half}{rest}{}", crlf(WORKED))).unwrap();
        assert_eq!(read_since(&dir, &at_end).adapter, Step::Ok);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A folder that couldn't be read before the Enable: whatever is there
    /// after may be from another start, so nothing is read as this one's.
    #[test]
    fn an_unreadable_mark_reads_nothing_as_this_start() {
        let dir = temp_folder("vdd-driver-log-unreadable-mark");
        std::fs::write(dir.join("log_2026-12-03.txt"), crlf(WORKED)).unwrap();
        let mark = Mark {
            unreadable: true,
            ..Mark::default()
        };
        let log = read_since(&dir, &mark);
        assert_eq!(log.read, "unreadable_before");
        assert_eq!(log.adapter, Step::Unknown);
        // A log that was missing then, and is there now, is this start's.
        assert_eq!(read_since(&dir, &Mark::default()).adapter, Step::Ok);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// More files than the cap: the newest may be among those not looked
    /// at, so the read says partial.
    #[test]
    fn a_folder_past_the_entry_cap_reads_as_partial() {
        let dir = temp_folder("vdd-driver-log-many");
        for day in 0..=MOST_ENTRIES {
            std::fs::write(dir.join(format!("log_{day:04}.txt")), "").unwrap();
        }
        std::fs::write(dir.join("log_9999.txt"), crlf(WORKED)).unwrap();
        let log = read_since(&dir, &Mark::default());
        assert_eq!(log.read, "partial");
        std::fs::remove_dir_all(&dir).unwrap();
        // At the cap exactly: all were looked at.
        let dir = temp_folder("vdd-driver-log-cap");
        for day in 1..MOST_ENTRIES {
            std::fs::write(dir.join(format!("log_{day:04}.txt")), "").unwrap();
        }
        std::fs::write(dir.join("log_9999.txt"), crlf(WORKED)).unwrap();
        assert_ne!(read_since(&dir, &Mark::default()).read, "partial");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// One start that wrote more than the read cap: only the end is read,
    /// from a whole line.
    #[test]
    fn a_start_past_the_read_cap_reads_its_end() {
        let dir = temp_folder("vdd-driver-log-long");
        let file = dir.join("log_2026-12-03.txt");
        let filler =
            "[x] [INFO] Driver Starting\r\n[x] [ERROR] Failed to initialize adapter. Status: 1\r\n"
                .repeat(((MOST_READ as usize) / 40) + 10);
        std::fs::write(&file, format!("{filler}{}", crlf(WORKED))).unwrap();
        assert!(std::fs::metadata(&file).unwrap().len() > MOST_READ);
        let log = read_since(&dir, &Mark::default());
        assert_eq!(log.adapter, Step::Ok, "the end, the last start");
        assert_eq!(log.read, "found");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_read_ends_at_the_length_seen_before_a_later_enable_appends() {
        use std::io::Write;
        let dir = temp_folder("vdd-driver-log-append");
        let file = dir.join("log_2026-12-03.txt");
        std::fs::write(&file, crlf(WORKED)).unwrap();
        let (_, end, _) = newest(&dir).unwrap();
        let mut writer = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        writer
            .write_all(
                b"[INFO] Driver Starting\r\n[ERROR] Failed to initialize adapter. Status: -1\r\n",
            )
            .unwrap();
        drop(writer);
        let bytes = read_from(&file, 0, end).unwrap();
        assert_eq!(
            parse(std::str::from_utf8(&bytes).unwrap()).adapter,
            Step::Ok
        );
        assert_eq!(bytes.len() as u64, end);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn publishing_a_completed_scan_cannot_block_its_read() {
        let helper: &'static Helper = Box::leak(Box::new(Helper::new()));
        let (sent, received) = std::sync::mpsc::channel();
        assert!(helper.run(
            || (),
            move |()| {
                sent.send(helper.start(|| {})).unwrap();
            }
        ));
        assert!(received
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap());
        assert_eq!(helper.peak(), 1);
    }

    /// A mark that stalls never holds up its caller, its read reports
    /// `no_mark`, and while it stalls every later job, across starts, is
    /// turned away: never more than one helper thread.
    #[test]
    fn one_stalled_helper_turns_later_jobs_away() {
        let helper: &'static Helper = Box::leak(Box::new(Helper::new()));
        let (release, released) = std::sync::mpsc::channel::<()>();
        let started = std::time::Instant::now();
        let stalled = PendingMark::dispatch(helper, move || {
            let _ = released.recv();
            Some(Mark::default())
        });
        assert!(
            started.elapsed() < std::time::Duration::from_millis(200),
            "no wait"
        );
        assert_eq!(stalled.take(), Err("no_mark"));
        for _ in 0..5 {
            assert_eq!(
                PendingMark::dispatch(helper, || Some(Mark::default())).take(),
                Err("busy")
            );
            assert!(!helper.start(|| {}));
        }
        // Its thread may not have counted itself yet: never more than one.
        assert!(helper.peak() <= 1);
        drop(release);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut mark = PendingMark(None);
        while std::time::Instant::now() < deadline {
            mark = PendingMark::dispatch(helper, || None);
            if mark.0.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(mark.0.is_some(), "free again once the job ended");
        // A finished mark is read; one whose folder is unknown says so.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let slot = mark.0.clone().unwrap();
        while slot.lock().unwrap().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(mark.take(), Err("unreadable"));
        assert_eq!(helper.peak(), 1);
    }

    /// A pre-Enable scan that was partial carries forward: a file other
    /// than the marked one isn't read as this start's, and the marked one
    /// is read as partial.
    #[test]
    fn a_partial_mark_reads_as_partial() {
        let dir = temp_folder("vdd-driver-log-partial-mark");
        let file = dir.join("log_2026-12-03.txt");
        std::fs::write(&file, crlf(WORKED)).unwrap();
        let marked = Mark {
            partial: true,
            ..mark(&dir)
        };
        let other = Mark {
            file: Some(dir.join("log_2026-12-02.txt")),
            partial: true,
            ..Mark::default()
        };
        assert_eq!(read_since(&dir, &other).read, "partial");
        assert_eq!(read_since(&dir, &other).adapter, Step::Unknown);
        assert_eq!(read_since(&dir, &marked).read, "partial");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_folder_or_file_is_missing() {
        let dir = temp_folder("vdd-driver-log-none");
        assert_eq!(
            read_since(&dir.join("Logs"), &Mark::default()).read,
            "missing"
        );
        std::fs::write(dir.join("other.txt"), "x\n").unwrap();
        assert_eq!(read_since(&dir, &Mark::default()).read, "missing");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A folder that is there but can't be listed is unreadable, not
    /// missing.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_cant_be_read_is_unreadable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_folder("vdd-driver-log-denied");
        std::fs::write(dir.join("log_2026-12-03.txt"), WORKED).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let denied = std::fs::read_dir(&dir).is_err();
        let read = read_since(&dir, &Mark::default()).read;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        // Root reads anything.
        if denied {
            assert_eq!(read, "unreadable");
        }
    }

    #[test]
    fn the_logs_are_in_the_drivers_folder() {
        assert_eq!(folder_in(Path::new("/vdd")), PathBuf::from("/vdd/Logs"));
    }
}
