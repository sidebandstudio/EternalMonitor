//! A failure that ends the host must never look like a console window that
//! flashes and closes (issue #59). An error returned during startup and a
//! panic on the GUI thread are written to the session log and the upload
//! outbox synchronously; the virtual display is turned off; then the failure
//! reporter process shows the message, so a dialog never holds up cleanup or
//! exit. A native crash only writes a fixed record (see `record`), which the
//! reporter or the next launch turns into the same log line, event and message.
//! A host that ends past the exception filter is reported by its exit code.

pub(crate) mod display;
pub(crate) mod lock;
mod offer;
pub mod port;
mod process;
mod record;
mod reporter;

pub(crate) use process::ProcessId;
pub use reporter::run_if_requested as run_reporter_if_requested;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

static REPORTED: AtomicBool = AtomicBool::new(false);
static WINDOW_SHOWN: AtomicBool = AtomicBool::new(false);
static SHOWN_AT: OnceLock<Instant> = OnceLock::new();

/// Test hook for the failure paths. Set `ETERNAL_SIMULATE_STARTUP_FAILURE` to
/// `error`, `error-later` (after 10 s), `panic`, `hang` (30 s) or, on Windows,
/// `crash`, `crash-thread` (on another thread), `crash-heap` (while another
/// thread holds the heap lock) or `fail-fast` (past the exception filter) to
/// fail while the window renderer starts; `early-error` to fail right after the failure reporter
/// starts; `panic-later` or, on Windows, `fail-fast-later` to fail 15 s after
/// the window works; `device-lost-later` to lose the window's graphics
/// device 15 s after the window works, with `-fail` or `-hang` to fail or
/// hang every replacement device; `device-lost-early-fail` to lose it at the
/// first frame and fail every replacement; or `surface-error` to report a surface
/// error on every frame of the first two seconds. A `-quiet` suffix skips the
/// message box.
/// Only debug builds and builds with the `fault-injection` feature read it;
/// a release build ignores it.
pub const SIMULATE_ENV: &str = "ETERNAL_SIMULATE_STARTUP_FAILURE";

/// Called once the window works, so later failures read as a stop, not a
/// failed start.
pub fn mark_window_shown() {
    WINDOW_SHOWN.store(true, Ordering::Relaxed);
    let _ = SHOWN_AT.set(Instant::now());
    reporter::mark(reporter::SHOWN);
}

pub(crate) fn window_shown() -> bool {
    WINDOW_SHOWN.load(Ordering::Relaxed)
}

fn crash_dir() -> Option<PathBuf> {
    Some(crate::settings::app_data_dir()?.join("crash"))
}

/// Panics on the main thread end the GUI and the process; report those. Other
/// threads belong to the pipeline, which the supervisor restarts, so they keep
/// the plain log line. Native crashes on any thread end the process.
pub fn install_failure_hooks() {
    install_panic_hook(|| {
        crate::vdd::disable();
    });
    #[cfg(windows)]
    prepare_crash_reporting();
    if simulated() == "early-error" {
        report(&format!("Simulated early failure from {SIMULATE_ENV}"));
        std::process::exit(1);
    }
}

/// Open this launch's crash record, install the exception filter and start
/// the reporter.
#[cfg(windows)]
fn prepare_crash_reporting() {
    use std::os::windows::fs::OpenOptionsExt;
    let Some(directory) = crash_dir() else {
        return;
    };
    if let Err(error) = fs::create_dir_all(&directory) {
        tracing::warn!(%error, "Could not prepare the crash record");
        return;
    }
    let owner = ProcessId::current();
    // Shared for delete, so the reporter can remove it after a crash.
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .share_mode(0x7)
        .open(reporter::owner_file(&directory, owner, reporter::RECORD));
    match file {
        Ok(file) => record::filter::install(file),
        Err(error) => tracing::warn!(%error, "Could not prepare the crash record"),
    }
    let launch_id = crate::telemetry::launch_id().unwrap_or_else(|| "-".to_string());
    reporter::start(&directory, owner, &launch_id);
}

/// The panic hook of [`install_failure_hooks`], ahead of the one before it,
/// with `disable_virtual_display` turning the virtual display off.
fn install_panic_hook(disable_virtual_display: impl Fn() + Send + Sync + 'static) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        on_panic(info, &disable_virtual_display);
        default_hook(info);
    }));
}

/// What [`install_failure_hooks`] does for a panic, by its thread, with
/// `disable_virtual_display` turning the virtual display off. A panic on
/// egui-wgpu's device replacement thread ends only that try: the window tries
/// again or gives up, and the stream, maybe on the virtual display, goes on.
/// One on a browser viewer's thread ends only that browser's connection.
fn on_panic(info: &std::panic::PanicHookInfo<'_>, disable_virtual_display: impl Fn()) {
    match std::thread::current().name() {
        Some("main") => {
            in_report_order(|| save(&panic_detail(info)), &disable_virtual_display, show)
        }
        Some(eframe::egui_wgpu::winit::REPLACEMENT_THREAD) => {
            tracing::warn!(panic = %info, "Making a new device for the window panicked");
        }
        #[cfg(feature = "browser-viewer")]
        Some(crate::browser::SETUP_THREAD | crate::browser::VIEW_THREAD) => {
            tracing::error!(panic = %info, "A browser's connection panicked");
        }
        _ => {
            tracing::error!(panic = %info, backtrace = %std::backtrace::Backtrace::force_capture(), "Host panic");
            disable_virtual_display();
        }
    }
}

/// Save the report, clean up, then ask for the message: the dialog never
/// holds the cleanup, and killing a stuck app cannot skip it.
fn in_report_order(
    save: impl FnOnce() -> Option<(&'static str, String)>,
    disable_virtual_display: impl FnOnce(),
    show: impl FnOnce(&str, &str),
) {
    let message = save();
    disable_virtual_display();
    if let Some((summary, body)) = message {
        show(summary, &body);
    }
}

/// At quit, turn the virtual display off with `disable`. When that does not
/// complete, as when an Enable outlasts the task's wait, the failure reporter
/// tries again once this process has exited, under the owner record's rules.
/// Quit does not wait any longer for it.
pub fn display_off_at_quit(disable: impl FnOnce() -> bool) {
    if !disable() {
        reporter::mark(reporter::DISPLAY);
    }
}

/// A normal quit leaves no crash record behind, and tells the reporter.
pub fn finish() {
    reporter::mark(reporter::DONE);
    if let Some(directory) = crash_dir() {
        let owner = ProcessId::current();
        let _ = fs::remove_file(reporter::owner_file(&directory, owner, reporter::RECORD));
    }
}

/// Report what earlier launches left that no reporter saved, and show
/// messages that no reporter showed.
pub fn take_previous_crashes() {
    let Some(directory) = crash_dir() else {
        return;
    };
    let previous = collect_previous(&directory, ProcessId::current());
    let log_path = crate::logging::session_log_path().display().to_string();
    recover(
        previous.records,
        |outcome| {
            crate::logging::append_now(&outcome.log_line()).and(crate::telemetry::queue_now(
                &outcome.event(),
                outcome.level(),
            ))
        },
        |outcome| {
            show(
                &outcome.summary,
                &message_body(&outcome.detail, &log_path, true),
            )
        },
    );
    for (title, body) in previous.messages {
        tracing::warn!("Showing a message from the last launch: {title}");
        show(&format!("{title} last time"), &body);
    }
}

/// Save each record an earlier launch left, synchronously to the log and the
/// outbox, and remove it only once both are saved; otherwise the next launch
/// tries again. Crashes are shown either way.
fn recover(
    records: Vec<(PathBuf, record::Record)>,
    mut save: impl FnMut(&Outcome) -> std::io::Result<()>,
    mut show: impl FnMut(&Outcome),
) {
    for (path, record) in records {
        let outcome = Outcome::new(record, None, true);
        match save(&outcome) {
            Ok(()) => {
                let _ = fs::remove_file(&path);
            }
            Err(error) => {
                tracing::warn!(%error, "Could not save a report from the last launch; keeping it")
            }
        }
        if outcome.crash {
            show(&outcome);
        }
    }
}

/// NTSTATUS exit codes that mean a crash although the exception filter left
/// no record. These faults end the process without running the filter, or
/// before it could write.
const CRASH_STATUSES: [u32; 5] = [
    // Access violation, the usual driver fault, when the filter could not
    // write its record.
    0xC000_0005,
    // __fastfail: Rust's abort, /GS stack-cookie and CRT checks.
    0xC000_0409,
    // Heap corruption that the heap manager detected.
    0xC000_0374,
    // Stack overflow: the filter has no stack left to run on.
    0xC000_00FD,
    // RaiseFailFastException.
    0xC000_0602,
];

const CLOSED: &str = "EternalMonitor closed without finishing";

/// How an ended launch is reported. A crash, a record the exception filter
/// wrote or a crash status as the exit code, is an error with a message.
/// Any other end without a normal quit (Task Manager, taskkill, a forced
/// close by Windows, unknown codes) is only noted, as information.
#[derive(Debug, PartialEq)]
struct Outcome {
    crash: bool,
    summary: String,
    detail: String,
}

impl Outcome {
    fn new(record: record::Record, module: Option<(&str, u64)>, previous_launch: bool) -> Self {
        let crash = record.thread != 0 || CRASH_STATUSES.contains(&record.code);
        let summary = if crash {
            summary(record.window_shown)
        } else {
            CLOSED
        };
        Self {
            crash,
            summary: if previous_launch {
                format!("{summary} last time")
            } else {
                summary.to_string()
            },
            detail: native_detail(record, module),
        }
    }

    fn event(&self) -> String {
        format!("{}: {}", self.summary, self.detail)
    }

    fn level(&self) -> &'static str {
        if self.crash {
            "error"
        } else {
            "info"
        }
    }

    fn log_line(&self) -> String {
        timestamped(if self.crash { "ERROR" } else { " INFO" }, &self.event())
    }
}

#[derive(Debug, Default, PartialEq)]
struct Previous {
    records: Vec<(PathBuf, record::Record)>,
    messages: Vec<(String, String)>,
}

/// Records and message requests that earlier launches left. A record is only
/// removed once its report is saved, so any record here still needs one, and
/// it stays until [`recover`] saves it. Other files of exited launches are
/// removed unless their reporter is still handling them; files of running
/// instances, including this one, are left alone.
fn collect_previous(directory: &Path, current: ProcessId) -> Previous {
    let mut previous = Previous::default();
    let Ok(entries) = fs::read_dir(directory) else {
        return previous;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Some(owner) = ProcessId::from_name(&name) else {
            continue;
        };
        if owner == current || owner.is_running() || reporter::still_reporting(directory, owner) {
            continue;
        }
        match path.extension().and_then(|extension| extension.to_str()) {
            Some(reporter::RECORD) => {
                if let Some((record, _)) = fs::read(&path).ok().and_then(|b| record::parse(&b)) {
                    previous.records.push((path, record));
                    continue;
                }
            }
            Some(reporter::REQUEST) => previous.messages.extend(reporter::take_request(&path)),
            _ => {}
        }
        let _ = fs::remove_file(&path);
    }
    previous
}

/// Report an error that is about to end startup, and pass it on unchanged.
pub fn fatal<E: std::fmt::Display>(error: E) -> E {
    report(&error.to_string());
    error
}

/// Record a fatal failure and tell the user without waiting for them.
pub fn report(detail: &str) {
    if let Some((summary, body)) = save(detail) {
        show(summary, &body);
    }
}

/// Record a failure that ended the window, run `cleanup`, then tell the user,
/// as for a panic.
pub fn report_after(detail: &str, cleanup: impl FnOnce()) {
    in_report_order(|| save(detail), cleanup, show);
}

/// Write the failure to the log and the outbox now. Only the first failure
/// per process is saved, so a panic that turns into an abort is not reported
/// twice. Returns the message to show.
fn save(detail: &str) -> Option<(&'static str, String)> {
    if REPORTED.swap(true, Ordering::SeqCst) {
        return None;
    }
    let summary = summary(window_shown());
    let log_path = crate::logging::session_log_path();
    if let Err(error) = crate::logging::append_now(&log_line(summary, detail)) {
        eprintln!("Could not write the session log: {error}");
    }
    let _ = crate::telemetry::queue_now(&format!("{summary}: {detail}"), "error");
    eprintln!("{summary}: {detail}");
    reporter::mark(reporter::DONE);
    // The message may offer a newer version: whoever shows it checks while
    // this process cleans up.
    reporter::mark(reporter::FAILED);
    if !reporter::started() {
        offer::begin();
    }
    Some((
        summary,
        message_body(detail, &log_path.display().to_string(), false),
    ))
}

/// The reporter shows the message; without one, this process does, after
/// everything else is saved and cleaned up.
fn show(title: &str, body: &str) {
    if !dialogs_wanted() {
        // Automation still sees when the message would have appeared.
        let _ = crate::logging::append_now(&timestamped(
            " INFO",
            &format!("Message not shown in automation: {title}"),
        ));
        return;
    }
    if !reporter::request_message(title, body) {
        show_message(title, body);
    }
}

/// Automation runs without a desktop to dismiss a dialog.
pub(crate) fn dialogs_wanted() -> bool {
    !(std::env::var("ETERNAL_HEADLESS").is_ok_and(|v| v.trim() == "1")
        || simulation_requested().trim().ends_with("-quiet"))
}

fn summary(window_shown: bool) -> &'static str {
    if window_shown {
        "EternalMonitor stopped unexpectedly"
    } else {
        "EternalMonitor could not start"
    }
}

fn log_line(summary: &str, detail: &str) -> String {
    timestamped("ERROR", &format!("{summary}: {detail}"))
}

/// An INFO line shaped like the tracing ones, for the session log written
/// directly: the reporter's own work, or a summary before the PC goes down.
pub(crate) fn info_line(text: &str) -> String {
    timestamped(" INFO", text)
}

/// A line from the failure reporter, which has no tracing subscriber, in
/// the session log. For the display guard around its turn off.
#[cfg(windows)]
pub(crate) fn reporter_log(warn: bool, text: &str) {
    let line = if warn {
        timestamped(" WARN", text)
    } else {
        info_line(text)
    };
    let _ = crate::logging::append_now(&line);
}

fn timestamped(level: &str, text: &str) -> String {
    use tracing_subscriber::fmt::time::FormatTime;
    let mut time = String::new();
    let _ = tracing_subscriber::fmt::time::SystemTime
        .format_time(&mut tracing_subscriber::fmt::format::Writer::new(&mut time));
    // The same shape as the tracing lines, so upload levels and searches match.
    format!("{time} {level} {}", text.replace(['\r', '\n'], " "))
}

fn message_body(detail: &str, log_path: &str, previous_launch: bool) -> String {
    let next = if previous_launch {
        ""
    } else {
        "Open EternalMonitor again. "
    };
    format!(
        "{detail}\n\nThe details are saved in the log file:\n{log_path}\n\n\
         {next}If this keeps happening, send that file through the feedback \
         form at eternalmonitor.dev/download.html."
    )
}

fn panic_detail(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info
        .payload()
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string());
    match info.location() {
        Some(location) => format!(
            "Internal error: {payload} ({}:{})",
            location.file(),
            location.line()
        ),
        None => format!("Internal error: {payload}"),
    }
}

fn native_detail(record: record::Record, module: Option<(&str, u64)>) -> String {
    // No thread: the reporter saw the process end without a crash record.
    match (record.thread, record.code) {
        (0, 0) => return "The process ended without a crash record".to_string(),
        (0, code) => return format!("Exit code 0x{code:08X} without a crash record"),
        _ => {}
    }
    let place = match module {
        Some((name, offset)) => format!("in {name}+0x{offset:X}"),
        None => format!("at 0x{:016X}", record.address),
    };
    format!(
        "Windows error 0x{:08X} {place} (thread {})",
        record.code, record.thread
    )
}

/// Test hook: `ETERNAL_SIMULATE_SLOW_EXIT_S=<seconds>` keeps a quitting host
/// alive that long after its cleanup, as a virtual display task that runs to
/// its limit does. Same builds as [`SIMULATE_ENV`].
pub const SLOW_EXIT_ENV: &str = "ETERNAL_SIMULATE_SLOW_EXIT_S";

pub fn simulate_slow_exit() {
    let seconds = simulation_value(SIMULATION_ALLOWED, || std::env::var(SLOW_EXIT_ENV).ok());
    if let Ok(seconds) = seconds.trim().parse::<u64>() {
        tracing::warn!(seconds, "Simulating a slow exit");
        std::thread::sleep(Duration::from_secs(seconds));
    }
}

/// Test hook: `ETERNAL_SIMULATE_RELAUNCH=no-ready` makes a copy started by
/// "Restart EternalMonitor" exit before it tells the old window it runs, as
/// a copy that fails to start does. The copy inherits it from the window
/// that starts it. Same builds as [`SIMULATE_ENV`].
pub const RELAUNCH_ENV: &str = "ETERNAL_SIMULATE_RELAUNCH";

pub fn simulate_relaunch_without_ready() -> bool {
    simulation_value(SIMULATION_ALLOWED, || std::env::var(RELAUNCH_ENV).ok()).trim() == "no-ready"
}

/// Which builds obey [`SIMULATE_ENV`]: debug builds and builds with the
/// `fault-injection` feature. A function of the two flags, so a debug test
/// can check the release combination too.
const fn simulation_allowed(debug_assertions: bool, fault_injection: bool) -> bool {
    debug_assertions || fault_injection
}

/// Decided at compile time; a release build drops the read below.
const SIMULATION_ALLOWED: bool =
    simulation_allowed(cfg!(debug_assertions), cfg!(feature = "fault-injection"));

/// The requested simulation, or nothing where this build does not allow one.
fn simulation_value(allowed: bool, requested: impl FnOnce() -> Option<String>) -> String {
    if allowed {
        requested().unwrap_or_default()
    } else {
        String::new()
    }
}

/// The value of [`SIMULATE_ENV`], in builds that may simulate failures.
fn simulation_requested() -> String {
    simulation_value(SIMULATION_ALLOWED, || std::env::var(SIMULATE_ENV).ok())
}

fn simulated() -> String {
    simulation_requested()
        .trim()
        .trim_end_matches("-quiet")
        .to_string()
}

/// Fail on purpose where the window renderer starts, when [`SIMULATE_ENV`] asks.
pub(crate) fn simulate_renderer_failure() -> Result<(), String> {
    match simulated().as_str() {
        "error" => Err(format!("Simulated renderer failure from {SIMULATE_ENV}")),
        "error-later" => {
            std::thread::sleep(Duration::from_secs(10));
            Err(format!("Simulated renderer failure from {SIMULATE_ENV}"))
        }
        "panic" => panic!("Simulated renderer panic from {SIMULATE_ENV}"),
        "hang" => {
            std::thread::sleep(Duration::from_secs(30));
            Ok(())
        }
        #[cfg(windows)]
        "crash" => {
            raise_access_violation();
            Ok(())
        }
        #[cfg(windows)]
        "crash-thread" => {
            let _ = std::thread::spawn(raise_access_violation).join();
            Ok(())
        }
        #[cfg(windows)]
        "fail-fast" => std::process::abort(),
        #[cfg(windows)]
        "crash-heap" => {
            // As after a fault inside the allocator: any allocation now blocks.
            static LOCKED: AtomicBool = AtomicBool::new(false);
            #[link(name = "kernel32")]
            extern "system" {
                fn GetProcessHeap() -> isize;
                fn HeapLock(heap: isize) -> i32;
            }
            std::thread::spawn(|| unsafe {
                HeapLock(GetProcessHeap());
                LOCKED.store(true, Ordering::SeqCst);
                loop {
                    std::thread::park();
                }
            });
            while !LOCKED.load(Ordering::SeqCst) {
                std::hint::spin_loop();
            }
            raise_access_violation();
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Fail on purpose while the window is up, when [`SIMULATE_ENV`] asks.
pub(crate) fn simulate_window_failure() {
    let later = SHOWN_AT
        .get()
        .is_some_and(|shown| shown.elapsed() > Duration::from_secs(15));
    match simulated().as_str() {
        "panic-later" if later => {
            panic!("Simulated panic after the window appeared, from {SIMULATE_ENV}")
        }
        #[cfg(windows)]
        "fail-fast-later" if later => std::process::abort(),
        _ => {}
    }
}

/// [`SIMULATE_ENV`] asks for `device-lost-later`, `device-lost-later-fail` or
/// `device-lost-later-hang` (every replacement device fails or never comes),
/// or `device-lost-early-fail` (at the first frame, before the window works).
#[cfg(any(debug_assertions, feature = "fault-injection"))]
pub(crate) fn device_loss_requested() -> bool {
    simulated().starts_with("device-lost-")
}

/// Fail or hang the choice of a replacement device, when [`SIMULATE_ENV`]
/// asks. It runs on egui-wgpu's replacement thread.
#[cfg(any(debug_assertions, feature = "fault-injection"))]
pub(crate) fn simulate_replacement_failure() -> Result<(), String> {
    match simulated().as_str() {
        "device-lost-later-fail" | "device-lost-early-fail" => {
            Err(format!("Simulated replacement failure from {SIMULATE_ENV}"))
        }
        "device-lost-later-hang" => loop {
            std::thread::park();
        },
        _ => Ok(()),
    }
}

/// True once when [`device_loss_requested`]: at the first frame for
/// `device-lost-early-*`, else 15 s after the window works. The window's
/// graphics device is to be lost then.
#[cfg(any(debug_assertions, feature = "fault-injection"))]
pub(crate) fn simulate_device_loss_now() -> bool {
    static DONE: AtomicBool = AtomicBool::new(false);
    let early = simulated().starts_with("device-lost-early");
    device_loss_requested()
        && (early
            || SHOWN_AT
                .get()
                .is_some_and(|shown| shown.elapsed() > Duration::from_secs(15)))
        && !DONE.swap(true, Ordering::SeqCst)
}

/// Count surface errors for the first two seconds of frames, when
/// [`SIMULATE_ENV`] asks.
pub(crate) fn simulate_surface_error(failures: &std::sync::atomic::AtomicU64) {
    static FIRST_FRAME: OnceLock<Instant> = OnceLock::new();
    if simulated() == "surface-error"
        && FIRST_FRAME.get_or_init(Instant::now).elapsed() < Duration::from_secs(2)
    {
        failures.fetch_add(1, Ordering::SeqCst);
    }
}

/// An access violation, as a faulting graphics driver raises.
#[cfg(windows)]
fn raise_access_violation() {
    unsafe { windows::Win32::System::Diagnostics::Debug::RaiseException(0xC000_0005, 0, None) };
}

/// Only when the reporter is not running. Windows draws a service-notification
/// box itself; a box owned by a process whose GUI thread is stuck would not
/// respond to OK.
#[cfg(windows)]
fn show_message(title: &str, body: &str) {
    offer::show_box(
        title,
        body,
        windows::Win32::UI::WindowsAndMessaging::MB_SERVICE_NOTIFICATION,
    );
}

#[cfg(not(windows))]
fn show_message(_title: &str, _body: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_distinguishes_a_failed_start_from_a_later_stop() {
        assert_eq!(summary(false), "EternalMonitor could not start");
        assert_eq!(summary(true), "EternalMonitor stopped unexpectedly");
    }

    #[test]
    fn log_line_is_one_error_line_the_upload_classifies() {
        let line = log_line(summary(false), "first\r\nsecond");
        assert!(!line.contains('\n') && !line.contains('\r'));
        assert!(line.contains(" ERROR EternalMonitor could not start: first  second"));
        // RFC 3339 UTC, as the tracing lines around it.
        assert!(line.split(' ').next().unwrap().ends_with('Z'));
    }

    #[test]
    fn message_names_the_error_and_the_log_file() {
        let log = r"C:\Users\a\AppData\Roaming\EternalMonitor\logs\eternal-host-session.log";
        let body = message_body("Windows error 0xC0000005 in igvk64.dll", log, false);
        assert!(body.starts_with("Windows error 0xC0000005 in igvk64.dll\n\n"));
        assert!(body.contains(log));
        assert!(body.contains("Open EternalMonitor again. If this keeps happening"));
        // Reported by the next launch, which is already open.
        let body = message_body("Windows error 0xC0000005", log, true);
        assert!(body.contains(log) && !body.contains("Open EternalMonitor again"));
    }

    #[test]
    fn native_detail_names_the_module_offset_or_the_address() {
        let record = record::Record {
            code: 0xC000_0005,
            address: 0x7FF8_1234_5678,
            thread: 6804,
            window_shown: false,
        };
        assert_eq!(
            native_detail(record, Some(("igvk64.dll", 0x1A2B3))),
            "Windows error 0xC0000005 in igvk64.dll+0x1A2B3 (thread 6804)"
        );
        assert_eq!(
            native_detail(record, None),
            "Windows error 0xC0000005 at 0x00007FF812345678 (thread 6804)"
        );
    }

    #[test]
    fn the_next_launch_takes_what_no_reporter_handled() {
        let directory = std::env::temp_dir().join(format!(
            "eternal-crash-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        let mut child = std::process::Command::new(if cfg!(windows) { "cmd" } else { "true" })
            .args(if cfg!(windows) {
                &["/c", "exit"][..]
            } else {
                &[][..]
            })
            .spawn()
            .unwrap();
        let exited = ProcessId {
            pid: child.id(),
            start: 7,
        };
        child.wait().unwrap();
        let me = ProcessId::current();
        let crashed = record::Record {
            code: 0xC000_0005,
            address: 0x1000,
            thread: 9,
            window_shown: true,
        };
        let mut bytes = [0u8; record::RECORD_LEN];
        record::format(crashed, &mut bytes);
        let write =
            |name: String, content: &[u8]| fs::write(directory.join(name), content).unwrap();
        write(format!("{exited}.rec"), &bytes);
        // A message the host asked for just before it ended, never shown.
        write(
            format!("{exited}.box"),
            b"EternalMonitor could not start\nbody",
        );
        // Acknowledged, so the process was released, but the reporter could
        // not save the report.
        let unsaved = ProcessId { start: 8, ..exited };
        write(
            format!("{unsaved}.rec"),
            &[&bytes[..], record::ACK].concat(),
        );
        let killed = ProcessId { start: 9, ..exited };
        write(format!("{killed}.rec"), b"");
        write(format!("{killed}.done"), b"");
        // A reporter, this test process standing in, still handles these.
        let reporting = ProcessId {
            start: 10,
            ..exited
        };
        write(format!("{reporting}.rec"), &bytes);
        write(format!("{reporting}.ready"), me.to_string().as_bytes());
        write(format!("{me}.rec"), &bytes);

        let previous = collect_previous(&directory, me);
        let records: Vec<_> = previous.records.iter().map(|(_, r)| *r).collect();
        assert_eq!(records, [crashed, crashed]);
        assert_eq!(
            previous.messages,
            [("EternalMonitor could not start".into(), "body".into())]
        );
        let mut left: Vec<String> = fs::read_dir(&directory)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        // Records stay until their reports are saved.
        let mut expected = [
            format!("{exited}.rec"),
            format!("{unsaved}.rec"),
            format!("{reporting}.ready"),
            format!("{reporting}.rec"),
            format!("{me}.rec"),
        ];
        expected.sort();
        assert_eq!(left, expected);
        assert_eq!(collect_previous(&directory, me).records.len(), 2);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_record_from_the_last_launch_stays_until_it_is_saved() {
        let directory = std::env::temp_dir().join(format!(
            "eternal-recover-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        let crash = record::Record {
            code: 0xC000_0005,
            address: 0x1000,
            thread: 9,
            window_shown: false,
        };
        let killed = record::Record {
            code: 1,
            address: 0,
            thread: 0,
            window_shown: true,
        };
        let records = vec![
            (directory.join("1-1.rec"), crash),
            (directory.join("2-1.rec"), killed),
        ];
        for (path, _) in &records {
            fs::write(path, b"x").unwrap();
        }
        let mut saved = Vec::new();
        let mut shown = Vec::new();
        recover(
            records,
            |outcome| {
                saved.push(outcome.log_line());
                if outcome.crash {
                    Err(std::io::ErrorKind::PermissionDenied.into())
                } else {
                    Ok(())
                }
            },
            |outcome| shown.push(outcome.summary.clone()),
        );
        assert!(directory.join("1-1.rec").exists());
        assert!(!directory.join("2-1.rec").exists());
        assert!(saved[0].contains(" ERROR EternalMonitor could not start last time: "));
        assert!(saved[1].contains(
            "  INFO EternalMonitor closed without finishing last time: Exit code 0x00000001"
        ));
        assert_eq!(shown, ["EternalMonitor could not start last time"]);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn only_crash_records_and_crash_statuses_are_crashes() {
        let ended = |code, thread| record::Record {
            code,
            address: 0,
            thread,
            window_shown: true,
        };
        // A record the exception filter wrote, whatever the code.
        assert!(Outcome::new(ended(0xE06D_7363, 42), None, false).crash);
        for code in CRASH_STATUSES {
            let outcome = Outcome::new(ended(code, 0), None, false);
            assert!(outcome.crash);
            assert_eq!(outcome.summary, "EternalMonitor stopped unexpectedly");
            assert_eq!(outcome.level(), "error");
        }
        // Task Manager's End task, Process.Kill, Restart Manager, unknown.
        for code in [1, 0xFFFF_FFFF, 0x4001_0004, 0] {
            let outcome = Outcome::new(ended(code, 0), None, false);
            assert!(!outcome.crash);
            assert_eq!(outcome.summary, CLOSED);
            assert_eq!(outcome.level(), "info");
        }
    }

    #[test]
    fn panic_detail_carries_message_and_location() {
        use std::sync::{Arc, Mutex};
        let captured = Arc::new(Mutex::new(String::new()));
        let sink = captured.clone();
        // The hook is process-wide; leave other tests' panics to the old one.
        let me = std::thread::current().id();
        let previous: Arc<dyn Fn(&std::panic::PanicHookInfo<'_>) + Send + Sync> =
            std::panic::take_hook().into();
        let fallback = previous.clone();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().id() == me {
                *sink.lock().unwrap() = panic_detail(info);
            } else {
                fallback(info);
            }
        }));
        let _ = std::panic::catch_unwind(|| panic!("renderer {}", "lost"));
        std::panic::set_hook(Box::new(move |info| previous(info)));
        let detail = captured.lock().unwrap().clone();
        assert!(
            detail.starts_with("Internal error: renderer lost (host"),
            "{detail}"
        );
        assert!(detail.contains("mod.rs:"), "{detail}");
    }

    /// Set for [`panic_hook_child`]: where it notes what happened.
    const PANIC_HOOK_CHILD: &str = "EM_TEST_PANIC_HOOK_CHILD";
    const PIPELINE_THREAD: &str = "test pipeline thread";

    /// Run alone, in its own process, by
    /// [`a_panic_making_a_window_device_leaves_the_virtual_display_on`]: the
    /// panic hook is process-wide. Installs the host's panic hook with a
    /// virtual display "turn off" that notes the thread it ran for, then
    /// panics on egui-wgpu's replacement thread and on another background
    /// thread.
    #[test]
    fn panic_hook_child() {
        use eframe::egui_wgpu::winit::{Answer, Asked, REPLACEMENT_THREAD, REPLACEMENT_TIMEOUT};
        let Some(notes) = std::env::var_os(PANIC_HOOK_CHILD).map(PathBuf::from) else {
            return;
        };
        let note = move |line: String| {
            use std::io::Write;
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&notes)
                .unwrap();
            writeln!(file, "{line}").unwrap();
        };
        let off = note.clone();
        install_panic_hook(move || {
            let thread = std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_string();
            off(format!("virtual display off: {thread}"));
        });

        // The painter's replacement thread panics, as in a driver.
        let start = Instant::now();
        let mut replacing =
            Answer::<()>::ask(REPLACEMENT_THREAD, start, REPLACEMENT_TIMEOUT, || {
                panic!("simulated panic making a device")
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !matches!(replacing.poll(start), Asked::Ended) {
            assert!(
                Instant::now() < deadline,
                "the painter never saw the try end"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        note("replacement ended".into());

        // One browser's connection, in the browser viewer.
        #[cfg(feature = "browser-viewer")]
        for name in [crate::browser::SETUP_THREAD, crate::browser::VIEW_THREAD] {
            let _ = std::thread::Builder::new()
                .name(name.into())
                .spawn(|| panic!("simulated browser panic"))
                .unwrap()
                .join();
        }
        note("browser ended".into());

        // Any other background thread.
        let _ = std::thread::Builder::new()
            .name(PIPELINE_THREAD.into())
            .spawn(|| panic!("simulated pipeline panic"))
            .unwrap()
            .join();
        note("pipeline ended".into());
    }

    #[test]
    fn a_panic_making_a_window_device_leaves_the_virtual_display_on() {
        use eframe::egui_wgpu::winit::{Replacement, REPLACEMENT_THREAD};
        let directory = std::env::temp_dir().join(format!(
            "eternal-panic-hook-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        let notes = directory.join("notes.txt");
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "startup::tests::panic_hook_child",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PANIC_HOOK_CHILD, &notes)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&child.stderr);
        assert!(child.status.success(), "{stderr}");
        let notes = fs::read_to_string(&notes).unwrap();
        // The worker's and the browser's panics left the virtual display
        // alone, the other thread's turned it off, in order.
        assert_eq!(
            notes.lines().collect::<Vec<_>>(),
            [
                "replacement ended",
                "browser ended",
                &format!("virtual display off: {PIPELINE_THREAD}"),
                "pipeline ended",
            ],
            "{stderr}"
        );
        assert!(!notes.contains(REPLACEMENT_THREAD));
        // The hook before the host's still ran for both.
        assert!(
            stderr.contains("simulated panic making a device"),
            "{stderr}"
        );
        assert!(stderr.contains("simulated pipeline panic"), "{stderr}");
        fs::remove_dir_all(directory).unwrap();

        // The painter counts the ended try as failed and tries again later.
        let start = Instant::now();
        let mut replacement = Replacement::default();
        replacement.lost(start);
        replacement.failed(start);
        assert_eq!(replacement.wait(start), Some(Duration::from_millis(500)));
    }

    #[test]
    fn a_gui_panic_turns_the_virtual_display_off_before_the_message() {
        let steps = std::cell::RefCell::new(Vec::new());
        in_report_order(
            || {
                steps.borrow_mut().push("saved");
                Some(("EternalMonitor stopped unexpectedly", "body".to_string()))
            },
            || steps.borrow_mut().push("virtual display off"),
            |title, _| {
                assert_eq!(title, "EternalMonitor stopped unexpectedly");
                steps.borrow_mut().push("message");
            },
        );
        assert_eq!(*steps.borrow(), ["saved", "virtual display off", "message"]);
        // An already reported failure still cleans up, without a second message.
        steps.borrow_mut().clear();
        in_report_order(
            || None,
            || steps.borrow_mut().push("virtual display off"),
            |_, _| steps.borrow_mut().push("message"),
        );
        assert_eq!(*steps.borrow(), ["virtual display off"]);
    }

    #[test]
    fn only_debug_and_fault_injection_builds_read_the_simulation_request() {
        // A release build: no debug assertions, no feature.
        assert!(!simulation_allowed(false, false));
        assert!(simulation_allowed(true, false));
        assert!(simulation_allowed(false, true));
        assert!(simulation_allowed(true, true));
        assert_eq!(
            SIMULATION_ALLOWED,
            cfg!(debug_assertions) || cfg!(feature = "fault-injection")
        );
        // Not allowed: the variable is not even read.
        let requested = || -> Option<String> { panic!("read in a build that ignores it") };
        assert_eq!(simulation_value(false, requested), "");
        assert_eq!(
            simulation_value(true, || Some("error-quiet".into())),
            "error-quiet"
        );
        assert_eq!(simulation_value(true, || None), "");
    }

    /// `cargo test --release` runs this; other builds may simulate.
    #[cfg(not(any(debug_assertions, feature = "fault-injection")))]
    #[test]
    fn release_builds_ignore_the_simulation_request() {
        std::env::set_var(SIMULATE_ENV, "error-quiet");
        assert_eq!(simulated(), "");
        assert!(simulate_renderer_failure().is_ok());
        assert_eq!(simulation_requested(), "");
        std::env::remove_var(SIMULATE_ENV);
    }

    #[test]
    fn simulation_is_off_unless_requested() {
        if std::env::var(SIMULATE_ENV).is_err() {
            assert!(simulate_renderer_failure().is_ok());
        }
    }
}
