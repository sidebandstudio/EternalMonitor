//! Lifecycle control for the bundled third-party virtual display driver (VDD).
//!
//! The driver is left DISABLED by default so no phantom monitor exists when EternalMonitor
//! isn't using it. We enable it only while actively capturing the virtual extended display.
//!
//! Enabling/disabling a driver device requires admin, so the installer registers two
//! "run with highest privileges" scheduled tasks (one per direction). Triggering an
//! already-elevated, pre-authorized task does not raise a UAC prompt, so the non-elevated
//! host can flip the virtual display on and off seamlessly.

#[cfg(windows)]
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
#[cfg(windows)]
use tracing::{info, warn};

static TASKS: DriverTasks = DriverTasks::new();

/// Whether the installer-owned driver tasks can be used. Stable values the GUI
/// can explain; the extended display falls back to mirroring in both failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VddTaskHealth {
    Ok,
    /// Windows reports the scheduled task does not exist (0x80070002): the
    /// app was installed without the display driver, or the tasks were removed.
    TasksMissing,
    /// A driver task is still running from an earlier request. Disabling or
    /// enabling a display device can hang until Windows restarts.
    NotResponding,
}

/// After a task times out, requests fall back to mirroring at once for this
/// long instead of each one waiting out the same hung task again.
#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
const STUCK_COOLDOWN: Duration = Duration::from_secs(60);

/// Why a driver task is requested. The gate throttles the pipeline's own
/// attempts; cleanup (at startup, at quit and after a panic) always tries
/// when the display may be on, so a refused attempt never strands it.
#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Attempt,
    Cleanup,
}

#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
#[derive(Debug, PartialEq, Eq)]
enum Gate {
    /// The device is already in the requested state; nothing to run.
    AlreadyDone,
    Refuse,
    Run,
}

#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskOutcome {
    Done,
    TimedOut,
    Queued,
    Missing,
    /// With the device state the Enable task found, when it said.
    Failed(Option<crate::vdd_device::DeviceState>),
}

/// What a failed Enable can tell about the device: the state the task
/// found, or why there is none.
pub(crate) type EnableReport = Result<crate::vdd_device::DeviceState, &'static str>;

/// Whether a request's scheduled task ran: started in Task Scheduler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dispatch {
    /// Task Scheduler started it.
    Ran,
    /// No task started: the gate refused or skipped it, the caller's check
    /// ended it on its turn, the display guard kept the display as it was,
    /// or the wrapper stopped before `Run()` (a disabled task, an earlier
    /// instance that did not finish, missing tasks).
    NotRun,
    /// The wrapper can't say: it was stopped while it waited, or failed
    /// with an error this host doesn't know.
    Unknown,
}

/// What the task wrapper's error says about whether it started the task
/// (`vdd_task.ps1`): its errors before `Run()` and after it are distinct.
#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
fn dispatch_from_stderr(stderr: &str) -> Dispatch {
    let stderr = stderr.trim();
    if stderr.contains("0x80070002")
        || stderr.starts_with("Previous VDD task timed out")
        || stderr.starts_with("VDD task cannot be started")
        || stderr.starts_with("VDD task did not start")
    {
        Dispatch::NotRun
    } else if stderr.starts_with("VDD task timed out:") && stderr.ends_with("(queued)") {
        // Requested, and Task Scheduler had not started it yet: it may
        // still run.
        Dispatch::Unknown
    } else if stderr.starts_with("VDD task timed out:") || stderr.starts_with("VDD task failed:") {
        Dispatch::Ran
    } else {
        Dispatch::Unknown
    }
}

#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
impl TaskOutcome {
    /// For an Enable task that ran and did not succeed.
    fn report(self) -> EnableReport {
        match self {
            Self::Failed(Some(state)) => Ok(state),
            Self::Failed(None) => Err("display task failed"),
            Self::TimedOut => Err("display task timed out"),
            Self::Queued => Err("display task queued"),
            Self::Missing => Err("display tasks missing"),
            Self::Done => Err("display task finished"),
        }
    }

    fn from_stderr(stderr: &str) -> Self {
        if stderr.contains("timed out") {
            if stderr.trim_end().ends_with(" (queued)") {
                Self::Queued
            } else {
                Self::TimedOut
            }
        } else if stderr.contains("0x80070002") {
            Self::Missing
        } else {
            Self::Failed(crate::vdd_device::from_task_stderr(stderr))
        }
    }
}

/// Remembers what the driver tasks last did. Every idle pipeline start used to
/// run the Disable task again (two to three seconds of PowerShell each time),
/// and a hung task made every later request wait out its timeout.
#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
struct TaskGate {
    known_enabled: Option<bool>,
    health: VddTaskHealth,
    /// When a task last timed out, and whether it was the Enable task.
    stuck: Option<(Instant, bool)>,
    /// An Enable task ran since the last completed Disable, so the display
    /// may be on, even when that Enable timed out and is still running.
    enable_ran: bool,
}

#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
impl TaskGate {
    const fn new() -> Self {
        Self {
            known_enabled: None,
            health: VddTaskHealth::Ok,
            stuck: None,
            enable_ran: false,
        }
    }

    fn before(&self, enabled: bool, purpose: Purpose, now: Instant) -> Gate {
        if self.known_enabled == Some(enabled) {
            return Gate::AlreadyDone;
        }
        if purpose == Purpose::Cleanup {
            // Missing tasks only matter if no Enable could have run.
            return if self.health == VddTaskHealth::TasksMissing && !self.enable_ran {
                Gate::Refuse
            } else {
                Gate::Run
            };
        }
        match self.health {
            VddTaskHealth::TasksMissing => Gate::Refuse,
            // An Enable that timed out can still finish and add the monitor,
            // so a Disable after it always runs. Refusing it left the monitor
            // behind when the user quit during the cooldown.
            VddTaskHealth::NotResponding
                if self.stuck.is_some_and(|(at, enabling)| {
                    (enabled || !enabling) && now.duration_since(at) < STUCK_COOLDOWN
                }) =>
            {
                Gate::Refuse
            }
            _ => Gate::Run,
        }
    }

    /// Forget that the tasks were missing, so the next attempt finds out
    /// whether Setup put them back. Still missing, that attempt fails fast.
    fn recheck(&mut self) {
        if self.health == VddTaskHealth::TasksMissing {
            self.health = VddTaskHealth::Ok;
        }
    }

    fn after(&mut self, enabled: bool, outcome: TaskOutcome, now: Instant) {
        self.known_enabled = None;
        if enabled && outcome != TaskOutcome::Missing {
            self.enable_ran = true;
        }
        if !enabled && outcome == TaskOutcome::Done {
            self.enable_ran = false;
        }
        match outcome {
            TaskOutcome::Done => {
                self.known_enabled = Some(enabled);
                self.health = VddTaskHealth::Ok;
                self.stuck = None;
            }
            TaskOutcome::TimedOut | TaskOutcome::Queued => {
                self.health = VddTaskHealth::NotResponding;
                self.stuck = Some((now, enabled));
            }
            TaskOutcome::Missing => self.health = VddTaskHealth::TasksMissing,
            TaskOutcome::Failed(_) => {}
        }
    }
}

/// Current health of the driver tasks, for the GUI.
pub fn task_health() -> VddTaskHealth {
    TASKS.health()
}

/// The user started or restarted the stream: missing driver tasks are looked
/// for again at the next attempt, since Setup may have repaired them.
pub fn recheck_tasks() {
    TASKS.gate.lock().recheck();
}

/// Runs one driver request at a time, from the gate check through the state
/// update. A Disable at shutdown must wait for an Enable that is still
/// running; checking the gate first let it read the old state, return
/// "already off", and leave the monitor on when the Enable finished.
struct DriverTasks {
    serial: parking_lot::Mutex<()>,
    gate: parking_lot::Mutex<TaskGate>,
    /// Disables running or waiting for their turn. A pipeline's own Disable
    /// does not queue behind one: the display ends up off either way, and
    /// a Mirror stream need not wait for it to show its first frame.
    disabling: std::sync::atomic::AtomicUsize,
}

#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
impl DriverTasks {
    const fn new() -> Self {
        Self {
            serial: parking_lot::Mutex::new(()),
            gate: parking_lot::Mutex::new(TaskGate::new()),
            disabling: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn health(&self) -> VddTaskHealth {
        self.gate.lock().health
    }

    /// The Disable at startup and at quit: on its own turn, no task runs
    /// when this host has nothing recorded (the state is unknown, and no
    /// Enable ran since the last completed Disable) and `already_off` then
    /// says the display is off. The skip records nothing, so the state stays
    /// unknown and the next Disable decides afresh. After an Enable, even
    /// one that timed out and may still be running, the Disable always runs.
    fn disable_unless_off(
        &self,
        on_turn: impl FnOnce(),
        already_off: impl FnOnce() -> bool,
        run: impl FnOnce(bool, &mut dyn FnMut()) -> TaskOutcome,
    ) -> bool {
        let skip = || {
            let idle = {
                let gate = self.gate.lock();
                gate.known_enabled.is_none() && !gate.enable_ran
            };
            idle && already_off()
        };
        self.set_enabled_unless(false, Purpose::Cleanup, || {}, on_turn, skip, run)
    }

    #[cfg(test)]
    fn set_enabled(
        &self,
        enabled: bool,
        purpose: Purpose,
        progress: impl FnMut(),
        run: impl FnOnce(bool, &mut dyn FnMut()) -> TaskOutcome,
    ) -> bool {
        self.set_enabled_on_turn(enabled, purpose, progress, || {}, run)
    }

    /// As `set_enabled`, calling `on_turn` once this request holds the turn:
    /// every request made after that queues behind it.
    fn set_enabled_on_turn(
        &self,
        enabled: bool,
        purpose: Purpose,
        progress: impl FnMut(),
        on_turn: impl FnOnce(),
        run: impl FnOnce(bool, &mut dyn FnMut()) -> TaskOutcome,
    ) -> bool {
        self.set_enabled_unless(enabled, purpose, progress, on_turn, || false, run)
    }

    /// As `set_enabled_on_turn`, returning true without running or recording
    /// anything when `skip`, asked on the turn, says so.
    fn set_enabled_unless(
        &self,
        enabled: bool,
        purpose: Purpose,
        mut progress: impl FnMut(),
        on_turn: impl FnOnce(),
        skip: impl FnOnce() -> bool,
        run: impl FnOnce(bool, &mut dyn FnMut()) -> TaskOutcome,
    ) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        struct Pending<'a>(Option<&'a std::sync::atomic::AtomicUsize>);
        impl Drop for Pending<'_> {
            fn drop(&mut self) {
                if let Some(count) = self.0 {
                    count.fetch_sub(1, SeqCst);
                }
            }
        }
        if !enabled {
            if purpose == Purpose::Attempt && self.disabling.load(SeqCst) > 0 {
                tracing::debug!("A Disable is already pending; not waiting for it");
                return true;
            }
            self.disabling.fetch_add(1, SeqCst);
        }
        let _pending = Pending((!enabled).then_some(&self.disabling));
        let _serial = loop {
            if let Some(guard) = self.serial.try_lock_for(Duration::from_millis(50)) {
                break guard;
            }
            progress();
        };
        on_turn();
        if skip() {
            return true;
        }
        // The gate guard ends with this statement. Logging below reads the
        // health through the same mutex, which deadlocked when the guard
        // lived through the whole match.
        let decision = self.gate.lock().before(enabled, purpose, Instant::now());
        match decision {
            Gate::AlreadyDone => return true,
            Gate::Refuse => {
                tracing::debug!(enabled, health = ?self.health(), "Skipping VDD task");
                return false;
            }
            Gate::Run => {}
        }
        let outcome = run(enabled, &mut progress);
        self.gate.lock().after(enabled, outcome, Instant::now());
        outcome == TaskOutcome::Done
    }
}

/// Scheduled task names — must match the ones the installer registers.
pub const TASK_ENABLE: &str = "EternalMonitor VDD Enable";
pub const TASK_DISABLE: &str = "EternalMonitor VDD Disable";

/// Trigger a pre-registered scheduled task by name. Returns true on success. Missing tasks
/// (e.g. a build installed without the VDD feature) just log a warning and return false —
/// the caller falls back to the primary display.
#[cfg(windows)]
fn run_task(task: &str, progress: &mut dyn FnMut()) -> TaskOutcome {
    run_task_with(task, progress, &mut Dispatch::NotRun)
}

/// [`run_task`], saying in `dispatch` whether Task Scheduler started it.
#[cfg(windows)]
fn run_task_with(task: &str, progress: &mut dyn FnMut(), dispatch: &mut Dispatch) -> TaskOutcome {
    use std::os::windows::process::CommandExt;
    *dispatch = Dispatch::NotRun;
    #[cfg(debug_assertions)]
    if let Some(outcome) = simulated_enable_failure(task) {
        warn!(task, ?outcome, "Simulating a failed VDD task");
        return outcome;
    }
    let started = Instant::now();
    // An Enable that timed out here can still be running in Task Scheduler;
    // each direction waits for the other first, so the last request wins.
    let other = if task == TASK_ENABLE {
        TASK_DISABLE
    } else {
        TASK_ENABLE
    };
    let script = format!(
        "& {{ {} }} -Task '{}' -After '{}'",
        include_str!("vdd_task.ps1"),
        task,
        other
    );
    let mut command = Command::new("powershell.exe");
    command
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .creation_flags(0x0800_0000)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            warn!(task, %error, "Failed to invoke the VDD task");
            return TaskOutcome::Failed(None);
        }
    };
    let call = if task == TASK_ENABLE {
        crate::stall::Call::VddEnable
    } else {
        crate::stall::Call::VddDisable
    };
    let deadline = Instant::now() + call.limits().limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                progress();
                std::thread::sleep(Duration::from_millis(50));
            }
            result => {
                if let Err(error) = result {
                    warn!(task, %error, "VDD task runner failed");
                } else {
                    crate::stall::log_timed_out(call, call.limits(), started.elapsed());
                }
                let _ = child.kill();
                let _ = child.wait();
                *dispatch = Dispatch::Unknown;
                return TaskOutcome::TimedOut;
            }
        }
    }
    crate::stall::note_finished(call, call.limits(), started.elapsed());

    match child.wait_with_output() {
        Ok(out) if out.status.success() => {
            info!(
                task,
                took_ms = started.elapsed().as_millis() as u64,
                "Completed VDD scheduled task"
            );
            *dispatch = Dispatch::Ran;
            TaskOutcome::Done
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            warn!(
                task,
                code = ?out.status.code(),
                took_ms = started.elapsed().as_millis() as u64,
                stderr = %stderr.trim_end(),
                stdout = %String::from_utf8_lossy(&out.stdout).trim_end(),
                "VDD scheduled task failed"
            );
            *dispatch = dispatch_from_stderr(&stderr);
            TaskOutcome::from_stderr(&stderr)
        }
        Err(error) => {
            warn!(task, error = %error, "Failed to read the VDD task result");
            *dispatch = Dispatch::Unknown;
            TaskOutcome::Failed(None)
        }
    }
}

/// Debug builds only, to check the failure paths on a PC whose tasks work:
/// `ETERNAL_SIMULATE_ENABLE_FAILURE=missing|timeout|failed` makes the Enable
/// task report that without running.
#[cfg(all(windows, debug_assertions))]
fn simulated_enable_failure(task: &str) -> Option<TaskOutcome> {
    if task != TASK_ENABLE {
        return None;
    }
    match std::env::var("ETERNAL_SIMULATE_ENABLE_FAILURE")
        .ok()?
        .as_str()
    {
        "missing" => Some(TaskOutcome::Missing),
        "timeout" => Some(TaskOutcome::TimedOut),
        "failed" => Some(TaskOutcome::Failed(None)),
        _ => None,
    }
}

/// Complete one installer-owned driver action while capture reports startup progress.
#[cfg_attr(not(windows), allow(dead_code))] // Only Windows capture asks.
pub(crate) fn set_enabled(enabled: bool, progress: impl FnMut()) -> bool {
    request(enabled, Purpose::Attempt, progress, &mut None)
}

/// Why an Enable the gate did not run failed.
#[cfg_attr(not(windows), allow(dead_code))] // Only Windows capture asks.
fn refused(health: VddTaskHealth) -> EnableReport {
    Err(match health {
        VddTaskHealth::TasksMissing => "display tasks missing",
        VddTaskHealth::NotResponding => "display task not responding",
        VddTaskHealth::Ok => "display task not run",
    })
}

/// Whether an Enable that failed never ran: the gate refused it (a task
/// that hung, missing tasks) or the tasks are gone, so no Enable task
/// touched the device.
#[cfg_attr(not(windows), allow(dead_code))] // Only Windows capture asks.
pub(crate) fn enable_refused(report: EnableReport) -> bool {
    matches!(
        report,
        Err("display task not responding" | "display tasks missing" | "display task not run")
    )
}

/// Why an Enable failed, for its log line's `reason=`: `task_missing` (the
/// installer's tasks are gone), `task_failed` (the task ran and failed; the
/// device state it found, when it said, is in the report), `task_queued` (the
/// wrapper timed out with an instance still queued), `timeout` (any other
/// timeout or cooldown), or `other`.
#[cfg_attr(not(windows), allow(dead_code))] // Only Windows capture asks.
pub(crate) fn enable_failure_reason(report: EnableReport) -> &'static str {
    match report {
        Ok(_) | Err("display task failed") => "task_failed",
        Err("display tasks missing") => "task_missing",
        Err("display task queued") => "task_queued",
        Err("display task timed out" | "display task not responding") => "timeout",
        Err(_) => "other",
    }
}

/// Turn the virtual display on. On failure, what the Enable task found
/// wrong with the device, or why it could not say.
#[cfg_attr(not(windows), allow(dead_code))] // Only Windows capture asks.
pub(crate) fn enable(progress: impl FnMut()) -> Result<(), EnableReport> {
    let mut ran = None;
    if request(true, Purpose::Attempt, progress, &mut ran) {
        Ok(())
    } else {
        Err(ran.map_or_else(|| refused(task_health()), TaskOutcome::report))
    }
}

/// [`enable`] for a Windows 10 start, which needs to know whether a task
/// ran: `go_on`, asked once this request holds the turn, just before the
/// gate and the task, can still stop it. The device's state and the gate
/// are as after [`enable`]; only the dispatch is told apart.
#[cfg_attr(not(windows), allow(dead_code))] // Only Windows capture asks.
pub(crate) fn enable_dispatched(
    go_on: impl FnOnce() -> bool,
    progress: impl FnMut(),
) -> (Dispatch, Result<(), EnableReport>) {
    #[cfg(windows)]
    {
        let mut ran = None;
        let mut dispatch = Dispatch::NotRun;
        let mut stopped = false;
        let done = TASKS.set_enabled_unless(
            true,
            Purpose::Attempt,
            progress,
            || {},
            || {
                stopped = !go_on();
                stopped
            },
            |enabled, progress| {
                let outcome = run_on_turn_with(enabled, Purpose::Attempt, progress, &mut dispatch);
                ran = Some(outcome);
                outcome
            },
        );
        if stopped {
            return (Dispatch::NotRun, Err(Err("display task not run")));
        }
        let result = if done {
            Ok(())
        } else {
            Err(ran.map_or_else(|| refused(task_health()), TaskOutcome::report))
        };
        (dispatch, result)
    }
    #[cfg(not(windows))]
    {
        let _ = (go_on, progress);
        (Dispatch::NotRun, Err(Err("display task not run")))
    }
}

fn request(
    enabled: bool,
    purpose: Purpose,
    progress: impl FnMut(),
    ran: &mut Option<TaskOutcome>,
) -> bool {
    request_on_turn(enabled, purpose, progress, || {}, ran)
}

fn request_on_turn(
    enabled: bool,
    purpose: Purpose,
    progress: impl FnMut(),
    on_turn: impl FnOnce(),
    ran: &mut Option<TaskOutcome>,
) -> bool {
    #[cfg(windows)]
    {
        TASKS.set_enabled_on_turn(enabled, purpose, progress, on_turn, |enabled, progress| {
            let outcome = run_on_turn(enabled, purpose, progress);
            *ran = Some(outcome);
            outcome
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (enabled, purpose, progress, ran);
        on_turn();
        false
    }
}

/// Run the driver task for `enabled`, once the gate let a request run.
#[cfg(windows)]
fn run_on_turn(enabled: bool, purpose: Purpose, progress: &mut dyn FnMut()) -> TaskOutcome {
    run_on_turn_with(enabled, purpose, progress, &mut Dispatch::NotRun)
}

/// [`run_on_turn`], saying in `dispatch` whether Task Scheduler started
/// the task: not when the display guard kept the display as it was.
#[cfg(windows)]
fn run_on_turn_with(
    enabled: bool,
    purpose: Purpose,
    progress: &mut dyn FnMut(),
    dispatch: &mut Dispatch,
) -> TaskOutcome {
    let mut outcome = TaskOutcome::Failed(None);
    // Read here, after the gate decided and before the task runs.
    let display_off = TASKS.gate.lock().known_enabled == Some(false);
    crate::startup::display::change(enabled, progress, |progress| {
        let change = crate::display_guard::Change {
            enabled,
            owner: crate::startup::ProcessId::current(),
            log: log_screens,
            display_off,
            // Start-up, quit and panics: nothing streams it after.
            cleanup: !enabled && purpose == Purpose::Cleanup,
        };
        outcome = crate::display_guard::around(
            change,
            || {
                run_task_with(
                    if enabled { TASK_ENABLE } else { TASK_DISABLE },
                    progress,
                    dispatch,
                )
            },
            |outcome| *outcome == TaskOutcome::Done,
            // Left on: the next turn off tries again.
            || TaskOutcome::Failed(None),
        );
        outcome == TaskOutcome::Done
    });
    outcome
}

/// `run_on_turn` for the Disable at startup, at quit and in a panic.
#[cfg(windows)]
fn run_cleanup(enabled: bool, progress: &mut dyn FnMut()) -> TaskOutcome {
    run_on_turn(enabled, Purpose::Cleanup, progress)
}

/// Disable the virtual display device (best effort — failures are non-fatal).
/// For startup, quit and panics: a hung or refused earlier task does not stop
/// it, and it waits for an Enable still running, within the task's bounds.
/// A host that never turned the display on runs no task when Windows reports
/// it disabled, so an idle quit doesn't wait on Task Scheduler. True when the
/// display is known or read to be off.
pub fn disable() -> bool {
    #[cfg(windows)]
    {
        TASKS.disable_unless_off(|| {}, device_off, run_cleanup)
    }
    #[cfg(not(windows))]
    {
        request(false, Purpose::Cleanup, || {}, &mut None)
    }
}

/// `disable` at startup, without holding up the first frame: the Disable
/// runs on its own thread, and this returns once it holds the turn, so
/// every later request (an Enable, the quit's Disable) still runs after it.
/// A hung task no longer keeps a Mirror stream black for up to 30 s.
///
/// A display Windows already reports disabled, as at almost every start,
/// runs no task, and its state stays unknown. That Disable was the task that
/// hung most often in the field, and every later request waited behind it
/// and failed.
pub fn disable_in_background() {
    let (held, turn) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("vdd-startup-off".into())
        .spawn(move || {
            let on_turn = move || {
                let _ = held.send(());
            };
            #[cfg(windows)]
            TASKS.disable_unless_off(on_turn, device_off, run_cleanup);
            #[cfg(not(windows))]
            request_on_turn(false, Purpose::Cleanup, || {}, on_turn, &mut None);
        });
    match spawned {
        Ok(_) => {
            let _ = turn.recv();
        }
        Err(_) => {
            disable();
        }
    }
}

/// How long the Disable at startup, at quit or in a panic waits for
/// Configuration Manager's read of the device before it runs the task.
#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
const DEVICE_READ_LIMIT: Duration = Duration::from_secs(2);

/// Whether Configuration Manager reads the device disabled, or confirms
/// there is none, said in the log.
#[cfg(windows)]
fn device_off() -> bool {
    off_within(crate::vdd_device::query_confirmed, DEVICE_READ_LIMIT)
}

/// Whether `query`, run on its own thread, reads the device disabled, or
/// confirms there is no device (`Missing`), within `limit`. A read that isn't
/// certain (`None`), doesn't answer in time, or whose thread can't start
/// counts as not disabled, so the Disable task runs under its own limit; a
/// late answer is dropped.
#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
fn off_within(
    query: impl FnOnce() -> Option<crate::vdd_device::DeviceState> + Send + 'static,
    limit: Duration,
) -> bool {
    let (answer, answered) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("vdd-device-read".into())
        .spawn(move || {
            let _ = answer.send(query());
        });
    match spawned.ok().map(|_| answered.recv_timeout(limit)) {
        Some(Ok(Some(crate::vdd_device::DeviceState::Missing))) => {
            tracing::info!("No virtual display device — not running the Disable task");
            true
        }
        Some(Ok(Some(device))) => {
            let off = reports_disabled(device);
            if off {
                tracing::info!("Virtual display already off — not running the Disable task");
            }
            off
        }
        Some(Ok(None)) => false,
        _ => {
            tracing::warn!(
                limit_ms = limit.as_millis() as u64,
                "Could not read the virtual display's state in time — running the Disable task"
            );
            false
        }
    }
}

/// Whether the device reads disabled (problem 22): a Disable has nothing to
/// turn off.
#[cfg_attr(not(windows), allow(dead_code))] // Driver tasks exist only on Windows.
fn reports_disabled(device: crate::vdd_device::DeviceState) -> bool {
    device == crate::vdd_device::DeviceState::Problem(22)
}

/// Disable the virtual display after `host` ended abnormally, if it owned the
/// display and no other host of this install runs. For the failure reporter.
#[cfg(windows)]
pub(crate) fn disable_for_ended(
    host: crate::startup::ProcessId,
    reporters: &[crate::startup::ProcessId],
) -> Result<bool, String> {
    crate::startup::display::disable_for_ended(
        host,
        || crate::startup::display::other_host(host, reporters),
        || {
            // The host's layout from before its turn on, which it kept on disk.
            let change = crate::display_guard::Change {
                enabled: false,
                owner: host,
                log: crate::startup::reporter_log,
                // Only for a turn on.
                display_off: false,
                // The host ended.
                cleanup: true,
            };
            crate::display_guard::around(
                change,
                || run_task(TASK_DISABLE, &mut || {}),
                |outcome| *outcome == TaskOutcome::Done,
                || TaskOutcome::Failed(None),
            ) == TaskOutcome::Done
        },
    )
}

/// The display guard's lines in this host's log.
#[cfg(windows)]
fn log_screens(warn: bool, text: &str) {
    if warn {
        warn!("{text}");
    } else {
        info!("{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The wrapper's errors before `Run()` started no task; those after it
    /// did; any other can't say (`vdd_task.ps1`).
    #[test]
    fn the_wrapper_says_whether_it_started_the_task() {
        for (stderr, dispatch) in [
            (
                "VDD task cannot be started: EternalMonitor VDD Enable\r\n",
                Dispatch::NotRun,
            ),
            (
                "VDD task did not start: EternalMonitor VDD Enable",
                Dispatch::NotRun,
            ),
            (
                "Previous VDD task timed out: EternalMonitor VDD Disable (in progress)",
                Dispatch::NotRun,
            ),
            ("Exception from HRESULT: 0x80070002", Dispatch::NotRun),
            (
                "VDD task timed out: EternalMonitor VDD Enable (in progress)",
                Dispatch::Ran,
            ),
            (
                "VDD task timed out: EternalMonitor VDD Enable (queued)",
                Dispatch::Unknown,
            ),
            (
                "VDD task failed: EternalMonitor VDD Enable, result=5",
                Dispatch::Ran,
            ),
            ("Access is denied.", Dispatch::Unknown),
            ("", Dispatch::Unknown),
        ] {
            assert_eq!(dispatch_from_stderr(stderr), dispatch, "{stderr}");
        }
    }

    #[test]
    fn a_device_already_off_is_not_disabled_again() {
        let mut gate = TaskGate::new();
        let now = Instant::now();
        // Unknown at launch: the first disable runs.
        assert_eq!(gate.before(false, Purpose::Attempt, now), Gate::Run);
        gate.after(false, TaskOutcome::Done, now);
        assert_eq!(gate.before(false, Purpose::Attempt, now), Gate::AlreadyDone);
        assert_eq!(gate.before(true, Purpose::Attempt, now), Gate::Run);
        gate.after(true, TaskOutcome::Done, now);
        assert_eq!(gate.before(true, Purpose::Attempt, now), Gate::AlreadyDone);
        assert_eq!(gate.before(false, Purpose::Attempt, now), Gate::Run);
    }

    #[test]
    fn a_display_windows_reports_disabled_at_startup_runs_no_disable_task() {
        use crate::vdd_device::DeviceState;
        use std::cell::Cell;
        let tasks = DriverTasks::new();
        let off = || reports_disabled(DeviceState::Problem(22));
        assert!(tasks.disable_unless_off(
            || {},
            off,
            |_, _| { panic!("ran the Disable task for a display that is off") }
        ));
        // Nothing is recorded: the state stays unknown.
        {
            let gate = tasks.gate.lock();
            assert_eq!(gate.known_enabled, None);
            assert!(!gate.enable_ran);
            assert_eq!(gate.health, VddTaskHealth::Ok);
        }
        // An unknown state never holds up an Enable: it runs at once, and
        // the Disable after it runs too.
        let ran = Cell::new(Vec::new());
        let run = |enabled: bool, _: &mut dyn FnMut()| {
            let mut calls = ran.take();
            calls.push(enabled);
            ran.set(calls);
            TaskOutcome::Done
        };
        assert!(tasks.set_enabled(true, Purpose::Attempt, || {}, run));
        assert!(tasks.set_enabled(false, Purpose::Cleanup, || {}, run));
        assert_eq!(ran.take(), vec![true, false]);

        // Any other state may be a display left on, or is unknown: the
        // Disable runs as before.
        for device in [
            DeviceState::Ready,
            DeviceState::NoMonitor,
            DeviceState::NotStarted,
            DeviceState::Problem(43),
            DeviceState::NoDriver,
            DeviceState::Missing,
        ] {
            let tasks = DriverTasks::new();
            let ran = Cell::new(false);
            tasks.disable_unless_off(
                || {},
                || reports_disabled(device),
                |_, _| {
                    ran.set(true);
                    TaskOutcome::Done
                },
            );
            assert!(ran.get(), "no Disable for {device:?}");
        }
    }

    /// Review r1: an Enable task the previous host gave up on can still be
    /// running, or not yet started, while the device reads disabled.
    /// Recording "off" then let it add the monitor, and every later Disable,
    /// the quit's too, found the display "already off": a phantom monitor
    /// stayed. The startup skip now records nothing.
    #[test]
    fn an_enable_left_running_by_the_previous_host_is_turned_off_at_quit() {
        use crate::vdd_device::DeviceState;
        use std::cell::Cell;
        let tasks = DriverTasks::new();
        // The Enable is still on its way, and Windows has not added the
        // display yet.
        let enable_running = Cell::new(true);
        let display_on = Cell::new(false);
        let device = || {
            if display_on.get() {
                DeviceState::Ready
            } else {
                DeviceState::Problem(22)
            }
        };
        assert!(tasks.disable_unless_off(
            || {},
            || reports_disabled(device()),
            |_, _| { panic!("ran the startup Disable for a display that reads disabled") }
        ));
        // The surviving Enable ends whenever it ends; then the host quits,
        // and the quit reads the device as `disable` does.
        if enable_running.replace(false) {
            display_on.set(true);
        }
        let disabled = tasks.disable_unless_off(
            || {},
            || reports_disabled(device()),
            |enabled, _| {
                assert!(!enabled);
                display_on.set(false);
                TaskOutcome::Done
            },
        );
        assert!(disabled);
        assert!(!display_on.get(), "a phantom monitor stayed after quit");
    }

    /// Review r3: with the startup skip recording nothing, an idle quit ran
    /// a Disable task, up to the task's 30 s limit when Task Scheduler
    /// stalled, holding up exit and the update helper.
    #[test]
    fn an_idle_quit_runs_the_disable_task_only_when_the_display_is_on() {
        use crate::vdd_device::DeviceState;
        use std::cell::Cell;
        let never = |_: bool, _: &mut dyn FnMut()| -> TaskOutcome {
            panic!("ran the Disable task for a display that reads disabled")
        };
        // Started and quit without a second screen: the device reads
        // disabled both times, and no task runs.
        let tasks = DriverTasks::new();
        assert!(tasks.disable_unless_off(
            || {},
            || reports_disabled(DeviceState::Problem(22)),
            never
        ));
        assert!(tasks.disable_unless_off(
            || {},
            || reports_disabled(DeviceState::Problem(22)),
            never
        ));
        assert_eq!(tasks.gate.lock().known_enabled, None);

        // A display that is on, or unreadable, is turned off as before.
        for device in [
            DeviceState::Ready,
            DeviceState::NoMonitor,
            DeviceState::Missing,
        ] {
            let tasks = DriverTasks::new();
            let ran = Cell::new(false);
            tasks.disable_unless_off(
                || {},
                || reports_disabled(device),
                |enabled, _| {
                    assert!(!enabled);
                    ran.set(true);
                    TaskOutcome::Done
                },
            );
            assert!(ran.get(), "no Disable at quit for {device:?}");
        }

        // After an Enable this host ran, completed or timed out, the device
        // may read disabled while the display is still coming: the Disable
        // runs whatever it reads.
        for enable in [TaskOutcome::Done, TaskOutcome::TimedOut] {
            let tasks = DriverTasks::new();
            tasks.set_enabled(true, Purpose::Attempt, || {}, |_, _| enable);
            let ran = Cell::new(false);
            let read = Cell::new(false);
            tasks.disable_unless_off(
                || {},
                || {
                    read.set(true);
                    reports_disabled(DeviceState::Problem(22))
                },
                |_, _| {
                    ran.set(true);
                    TaskOutcome::Done
                },
            );
            assert!(
                ran.get(),
                "no Disable at quit after an Enable that {enable:?}"
            );
            assert!(
                !read.get(),
                "read the device after an Enable that {enable:?}"
            );
        }
    }

    /// Configuration Manager's read of the device had no limit: a read that
    /// hung held the startup, quit and panic Disables, and every request
    /// behind them, for as long as it hung.
    #[test]
    fn a_device_read_that_hangs_runs_the_disable_task_after_its_limit() {
        use crate::vdd_device::DeviceState;
        use std::cell::Cell;
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (done, finished) = std::sync::mpsc::channel();
        let started = Instant::now();
        std::thread::spawn(move || {
            let tasks = DriverTasks::new();
            let ran = Cell::new(false);
            let hung = move || {
                let _ = held.recv();
                Some(DeviceState::Problem(22))
            };
            tasks.disable_unless_off(
                || {},
                || off_within(hung, DEVICE_READ_LIMIT),
                |enabled, _| {
                    assert!(!enabled);
                    ran.set(true);
                    TaskOutcome::Done
                },
            );
            let _ = done.send(ran.get());
        });
        let ran = finished
            .recv_timeout(DEVICE_READ_LIMIT + Duration::from_secs(5))
            .expect("the Disable waited on a hung device read past its limit");
        assert!(ran, "a hung device read skipped the Disable task");
        assert!(started.elapsed() >= DEVICE_READ_LIMIT);
        // The read answers late; nothing waits for it.
        let _ = release.send(());
    }

    #[test]
    fn a_device_read_that_answers_disabled_at_once_keeps_the_skip() {
        use crate::vdd_device::DeviceState;
        let tasks = DriverTasks::new();
        let started = Instant::now();
        assert!(tasks.disable_unless_off(
            || {},
            || off_within(|| Some(DeviceState::Problem(22)), DEVICE_READ_LIMIT),
            |_, _| panic!("ran the Disable task for a display that reads disabled")
        ));
        assert!(started.elapsed() < DEVICE_READ_LIMIT);
        for device in [Some(DeviceState::Ready), None] {
            assert!(!off_within(move || device, DEVICE_READ_LIMIT), "{device:?}");
        }
    }

    /// Windows 10, where Setup installs no driver: Windows confirms there is
    /// no device (`Missing`), so the Disable at startup and quit runs no
    /// task, and no missing task is logged at every launch. A read that isn't
    /// certain (`None`) still runs it.
    #[test]
    fn a_confirmed_absent_device_runs_no_disable_task() {
        use crate::vdd_device::DeviceState;
        use std::cell::Cell;
        let tasks = DriverTasks::new();
        assert!(tasks.disable_unless_off(
            || {},
            || off_within(|| Some(DeviceState::Missing), DEVICE_READ_LIMIT),
            |_, _| panic!("ran the Disable task with no device to turn off")
        ));
        let ran = Cell::new(false);
        tasks.disable_unless_off(
            || {},
            || off_within(|| None, DEVICE_READ_LIMIT),
            |_, _| {
                ran.set(true);
                TaskOutcome::Missing
            },
        );
        assert!(
            ran.get(),
            "an uncertain device read skipped the Disable task"
        );
        assert_eq!(tasks.health(), VddTaskHealth::TasksMissing);
    }

    #[test]
    fn a_hung_task_is_not_waited_out_again_until_the_cooldown_ends() {
        let mut gate = TaskGate::new();
        let now = Instant::now();
        gate.after(true, TaskOutcome::TimedOut, now);
        assert_eq!(gate.health, VddTaskHealth::NotResponding);
        assert_eq!(
            gate.before(true, Purpose::Attempt, now + Duration::from_secs(5)),
            Gate::Refuse
        );
        // A late Enable may still add the monitor, so Disable runs.
        assert_eq!(
            gate.before(false, Purpose::Attempt, now + Duration::from_secs(5)),
            Gate::Run
        );
        assert_eq!(
            gate.before(true, Purpose::Attempt, now + STUCK_COOLDOWN),
            Gate::Run
        );
        gate.after(true, TaskOutcome::Done, now + STUCK_COOLDOWN);
        assert_eq!(gate.health, VddTaskHealth::Ok);

        // After a Disable times out, both directions wait for the cooldown.
        gate.after(false, TaskOutcome::TimedOut, now);
        assert_eq!(
            gate.before(false, Purpose::Attempt, now + Duration::from_secs(5)),
            Gate::Refuse
        );
        assert_eq!(
            gate.before(true, Purpose::Attempt, now + Duration::from_secs(5)),
            Gate::Refuse
        );
    }

    #[test]
    fn quitting_after_an_enable_timed_out_still_turns_the_display_off() {
        use std::cell::Cell;
        let tasks = DriverTasks::new();
        let display_on = Cell::new(false);
        // The Enable task outlives the host's wait, then adds the monitor
        // after capture has fallen back to mirroring.
        assert!(!tasks.set_enabled(
            true,
            Purpose::Attempt,
            || {},
            |_, _| {
                display_on.set(true);
                TaskOutcome::TimedOut
            }
        ));
        // Quitting within the cooldown. Any Disable runs here, not only the
        // quit's cleanup.
        let disabled = tasks.set_enabled(
            false,
            Purpose::Attempt,
            || {},
            |enabled, _| {
                display_on.set(enabled);
                TaskOutcome::Done
            },
        );
        assert!(disabled, "the Disable task was refused");
        assert!(!display_on.get(), "the monitor stayed after exit");
    }

    #[test]
    fn an_enable_the_host_gave_up_on_cannot_undo_the_disable_at_quit() {
        use std::cell::Cell;
        let tasks = DriverTasks::new();
        let display_on = Cell::new(false);
        // The Enable task keeps running after the host stops waiting, and
        // adds the monitor when it ends.
        let enable_running = Cell::new(false);
        let enable_ends = || {
            if enable_running.replace(false) {
                display_on.set(true);
            }
        };
        assert!(!tasks.set_enabled(
            true,
            Purpose::Attempt,
            || {},
            |_, _| {
                enable_running.set(true);
                TaskOutcome::TimedOut
            }
        ));
        assert!(tasks.set_enabled(
            false,
            Purpose::Attempt,
            || {},
            |enabled, _| {
                // Every Disable runs vdd_task.ps1 with -After Enable, which
                // waits for the Enable task to end.
                if !enabled {
                    enable_ends();
                }
                display_on.set(enabled);
                TaskOutcome::Done
            }
        ));
        // The host has quit by the time anything still running ends.
        enable_ends();
        assert!(
            !display_on.get(),
            "a late Enable added the monitor after quit"
        );
    }

    #[test]
    fn missing_tasks_stop_further_attempts_and_failures_forget_the_state() {
        let mut gate = TaskGate::new();
        let now = Instant::now();
        gate.after(false, TaskOutcome::Done, now);
        gate.after(true, TaskOutcome::Failed(None), now);
        // A failed task leaves the device state unknown, so disable runs again.
        assert_eq!(gate.before(false, Purpose::Attempt, now), Gate::Run);
        gate.after(false, TaskOutcome::Missing, now);
        assert_eq!(
            gate.before(true, Purpose::Attempt, now + STUCK_COOLDOWN * 10),
            Gate::Refuse
        );
    }

    #[test]
    fn quitting_inside_the_cooldown_after_an_enable_timed_out_still_disables() {
        let tasks = DriverTasks::new();
        // The Enable timed out here; Task Scheduler may still be running it.
        assert!(!tasks.set_enabled(
            true,
            Purpose::Attempt,
            || {},
            |_, _| { TaskOutcome::TimedOut }
        ));
        // The pipeline's own Enable stays throttled during the cooldown.
        assert!(!tasks.set_enabled(
            true,
            Purpose::Attempt,
            || {},
            |_, _| { panic!("an attempt inside the cooldown must not run") }
        ));
        // The quit's Disable still runs.
        let mut ran = Vec::new();
        assert!(tasks.set_enabled(
            false,
            Purpose::Cleanup,
            || {},
            |enabled, _| {
                ran.push(enabled);
                TaskOutcome::Done
            }
        ));
        assert_eq!(ran, [false]);
        assert_eq!(tasks.gate.lock().known_enabled, Some(false));
    }

    #[test]
    fn cleanup_skips_only_a_display_this_host_cannot_have_turned_on() {
        let now = Instant::now();
        // Off for certain: nothing to do.
        let mut gate = TaskGate::new();
        gate.after(false, TaskOutcome::Done, now);
        assert_eq!(gate.before(false, Purpose::Cleanup, now), Gate::AlreadyDone);
        // The tasks were missing from the start: no Enable ever ran.
        let mut gate = TaskGate::new();
        gate.after(false, TaskOutcome::Missing, now);
        assert_eq!(gate.before(false, Purpose::Cleanup, now), Gate::Refuse);
        // An Enable ran before the tasks went missing: try anyway.
        let mut gate = TaskGate::new();
        gate.after(true, TaskOutcome::Done, now);
        gate.after(false, TaskOutcome::Missing, now);
        assert_eq!(gate.before(false, Purpose::Cleanup, now), Gate::Run);
        // A failed Disable leaves the state unknown, so quit tries again.
        let mut gate = TaskGate::new();
        gate.after(true, TaskOutcome::Done, now);
        gate.after(false, TaskOutcome::Failed(None), now);
        assert_eq!(gate.before(false, Purpose::Cleanup, now), Gate::Run);
    }

    #[test]
    fn try_again_after_setup_repairs_missing_tasks_runs_the_task() {
        let tasks = DriverTasks::new();
        let missing = |_: bool, _: &mut dyn FnMut()| TaskOutcome::Missing;
        assert!(!tasks.set_enabled(true, Purpose::Attempt, || {}, missing));
        assert_eq!(tasks.health(), VddTaskHealth::TasksMissing);
        // Restarts on their own still do not run PowerShell for nothing.
        assert!(!tasks.set_enabled(
            true,
            Purpose::Attempt,
            || {},
            |_, _| { panic!("missing tasks are not retried without the user") }
        ));
        // Try again before Setup ran: the task is looked for, and still missing.
        tasks.gate.lock().recheck();
        assert!(!tasks.set_enabled(true, Purpose::Attempt, || {}, missing));
        assert_eq!(tasks.health(), VddTaskHealth::TasksMissing);
        // Setup repaired the tasks; Try again turns the second screen on.
        tasks.gate.lock().recheck();
        let mut ran = 0;
        assert!(tasks.set_enabled(
            true,
            Purpose::Attempt,
            || {},
            |_, _| {
                ran += 1;
                TaskOutcome::Done
            }
        ));
        assert_eq!(ran, 1);
        assert_eq!(tasks.health(), VddTaskHealth::Ok);
    }

    #[test]
    fn try_again_and_start_in_the_window_look_for_repaired_tasks() {
        // The only test that touches the process-wide gate.
        let (supervisor_tx, _commands) = std::sync::mpsc::channel();
        let control = crate::control::GuiControl {
            shared: crate::control::SharedControl::new(9876, 15_000_000),
            supervisor_tx,
        };
        for request in [
            crate::control::GuiControl::request_restart,
            crate::control::GuiControl::request_start,
        ] {
            TASKS
                .gate
                .lock()
                .after(true, TaskOutcome::Missing, Instant::now());
            assert_eq!(task_health(), VddTaskHealth::TasksMissing);
            request(&control);
            assert_eq!(task_health(), VddTaskHealth::Ok);
        }
    }

    #[test]
    fn a_refused_task_with_debug_logging_returns_instead_of_deadlocking() {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let tasks = DriverTasks::new();
            tasks
                .gate
                .lock()
                .after(true, TaskOutcome::Missing, Instant::now());
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_writer(std::io::sink)
                .finish();
            crate::logging::prepare_log_capture();
            let ran = tracing::subscriber::with_default(subscriber, || {
                tasks.set_enabled(
                    true,
                    Purpose::Attempt,
                    || {},
                    |_, _| panic!("a refused task must not run"),
                )
            });
            let _ = done_tx.send(ran);
        });
        let ran = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("set_enabled deadlocked on the gate mutex");
        assert!(!ran);
    }

    #[test]
    fn a_disable_waits_for_a_running_enable_instead_of_reading_stale_state() {
        use std::sync::mpsc::channel;
        use std::sync::{Arc, Mutex};
        let tasks = Arc::new(DriverTasks::new());
        let runs = Arc::new(Mutex::new(Vec::new()));
        let record = |runs: &Arc<Mutex<Vec<bool>>>, enabled| runs.lock().unwrap().push(enabled);
        // Startup leaves the device known to be off.
        assert!(tasks.set_enabled(
            false,
            Purpose::Attempt,
            || {},
            |e, _| {
                record(&runs, e);
                TaskOutcome::Done
            }
        ));

        let (started_tx, started_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let enable = {
            let (tasks, runs) = (Arc::clone(&tasks), Arc::clone(&runs));
            std::thread::spawn(move || {
                tasks.set_enabled(
                    true,
                    Purpose::Attempt,
                    || {},
                    |e, _| {
                        record(&runs, e);
                        started_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        TaskOutcome::Done
                    },
                )
            })
        };
        started_rx.recv().unwrap();

        // Shutdown asks for Disable while Enable is still running.
        let (waiting_tx, waiting_rx) = channel();
        let disable = {
            let (tasks, runs) = (Arc::clone(&tasks), Arc::clone(&runs));
            std::thread::spawn(move || {
                tasks.set_enabled(
                    false,
                    Purpose::Cleanup,
                    || {
                        let _ = waiting_tx.send(());
                    },
                    |e, _| {
                        record(&runs, e);
                        TaskOutcome::Done
                    },
                )
            })
        };
        assert!(
            waiting_rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "Disable returned without waiting for the running Enable"
        );
        release_tx.send(()).unwrap();
        assert!(enable.join().unwrap());
        assert!(disable.join().unwrap());
        assert_eq!(*runs.lock().unwrap(), vec![false, true, false]);
        assert_eq!(tasks.gate.lock().known_enabled, Some(false));
    }

    #[test]
    fn enable_failures_without_a_device_state_say_why() {
        use crate::vdd_device::DeviceState;
        assert_eq!(
            TaskOutcome::Failed(Some(DeviceState::Problem(43))).report(),
            Ok(DeviceState::Problem(43))
        );
        assert_eq!(
            TaskOutcome::Failed(None).report(),
            Err("display task failed")
        );
        assert_eq!(
            TaskOutcome::TimedOut.report(),
            Err("display task timed out")
        );
        assert_eq!(TaskOutcome::Missing.report(), Err("display tasks missing"));
        // The log line's reason for each.
        for (outcome, reason) in [
            (
                TaskOutcome::Failed(Some(DeviceState::Problem(43))),
                "task_failed",
            ),
            (TaskOutcome::Failed(None), "task_failed"),
            (TaskOutcome::TimedOut, "timeout"),
            (TaskOutcome::Queued, "task_queued"),
            (TaskOutcome::Missing, "task_missing"),
            (TaskOutcome::Done, "other"),
        ] {
            assert_eq!(
                enable_failure_reason(outcome.report()),
                reason,
                "{outcome:?}"
            );
        }
        for (health, reason) in [
            (VddTaskHealth::TasksMissing, "task_missing"),
            (VddTaskHealth::NotResponding, "timeout"),
            (VddTaskHealth::Ok, "other"),
        ] {
            assert_eq!(enable_failure_reason(refused(health)), reason, "{health:?}");
        }
        // The gate refused to run the task at all.
        assert_eq!(
            refused(VddTaskHealth::TasksMissing),
            Err("display tasks missing")
        );
        assert_eq!(
            refused(VddTaskHealth::NotResponding),
            Err("display task not responding")
        );
        assert_eq!(refused(VddTaskHealth::Ok), Err("display task not run"));
    }

    /// Runs `set_enabled` on a thread; `None` if it has not returned in 2 s.
    fn returns_within(
        tasks: &std::sync::Arc<DriverTasks>,
        enabled: bool,
        purpose: Purpose,
        runs: std::sync::Arc<std::sync::Mutex<Vec<bool>>>,
    ) -> Option<bool> {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let tasks = std::sync::Arc::clone(tasks);
        std::thread::spawn(move || {
            let ran = tasks.set_enabled(
                enabled,
                purpose,
                || {},
                |e, _| {
                    runs.lock().unwrap().push(e);
                    TaskOutcome::Done
                },
            );
            let _ = done_tx.send(ran);
        });
        done_rx.recv_timeout(Duration::from_secs(2)).ok()
    }

    #[test]
    fn a_mirror_start_does_not_wait_behind_the_startup_disable() {
        use std::sync::mpsc::channel;
        use std::sync::{Arc, Mutex};
        let tasks = Arc::new(DriverTasks::new());
        let runs = Arc::new(Mutex::new(Vec::new()));
        // The startup Disable holds the turn: its task is hung.
        let (started_tx, started_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let startup = {
            let tasks = Arc::clone(&tasks);
            std::thread::spawn(move || {
                tasks.set_enabled(
                    false,
                    Purpose::Cleanup,
                    || {},
                    |_, _| {
                        started_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        TaskOutcome::Done
                    },
                )
            })
        };
        started_rx.recv().unwrap();
        // The Mirror pipeline's Disable returns at once and runs nothing.
        assert_eq!(
            returns_within(&tasks, false, Purpose::Attempt, Arc::clone(&runs)),
            Some(true),
            "the pipeline waited behind the startup Disable"
        );
        // An Enable still waits its turn, then runs after the Disable.
        let (enable_tx, enable_rx) = channel();
        {
            let (tasks, runs) = (Arc::clone(&tasks), Arc::clone(&runs));
            std::thread::spawn(move || {
                let _ = enable_tx.send(returns_within(&tasks, true, Purpose::Attempt, runs));
            });
        }
        assert!(
            enable_rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "the Enable did not wait"
        );
        release_tx.send(()).unwrap();
        assert!(startup.join().unwrap());
        assert_eq!(enable_rx.recv().unwrap(), Some(true));
        assert_eq!(*runs.lock().unwrap(), vec![true]);
        // With nothing pending, a pipeline Disable runs again.
        assert_eq!(
            returns_within(&tasks, false, Purpose::Attempt, Arc::clone(&runs)),
            Some(true)
        );
        assert_eq!(*runs.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn task_errors_are_classified_from_the_script_output() {
        for stderr in [
            "VDD task timed out: EternalMonitor VDD Enable (queued)\r\n",
            "Previous VDD task timed out: EternalMonitor VDD Disable (queued)",
        ] {
            assert_eq!(TaskOutcome::from_stderr(stderr), TaskOutcome::Queued);
        }
        assert_eq!(
            TaskOutcome::from_stderr("VDD task timed out: EternalMonitor VDD Enable (in progress)"),
            TaskOutcome::TimedOut
        );
        assert_eq!(
            TaskOutcome::from_stderr("Previous VDD task timed out: EternalMonitor VDD Disable"),
            TaskOutcome::TimedOut
        );
        assert_eq!(
            TaskOutcome::from_stderr(
                "Das System kann die angegebene Datei nicht finden. (Ausnahme von HRESULT: 0x80070002)"
            ),
            TaskOutcome::Missing
        );
        assert_eq!(
            TaskOutcome::from_stderr("VDD task failed: x, result=1"),
            TaskOutcome::Failed(None)
        );
        // The Enable task says what it found wrong with the device.
        assert_eq!(
            TaskOutcome::from_stderr("VDD task failed: EternalMonitor VDD Enable, result=5"),
            TaskOutcome::Failed(Some(crate::vdd_device::DeviceState::NoMonitor))
        );
    }
}
