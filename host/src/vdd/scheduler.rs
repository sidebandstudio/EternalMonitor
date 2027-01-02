//! Run a fixed display task, waiting for previous work in either direction.
//! The worker owns all COM interfaces and never holds the display gate.

use super::{TaskOutcome, TASK_DISABLE, TASK_ENABLE};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const PREVIOUS: Duration = Duration::from_secs(10);
// A viewer reconnecting during an earlier Disable is already receiving
// the mirror. Let that Disable finish for one more interval. No new Run
// is sent while it remains busy, and the outer 30 s limit still applies.
const RECONNECT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(10);

/// Only one side can win. If the caller gave up in Connect, GetTask or
/// Settings, a late return must never submit a new display change.
#[derive(Default)]
pub(super) struct Submission {
    taken: AtomicBool,
    #[cfg(windows)]
    timed: std::sync::OnceLock<std::time::Instant>,
}

/// Measure the first Run in each direction. A release at quit can follow
/// the session summary, so the next session resets the two slots.
#[derive(Default)]
struct Samples {
    enable: bool,
    disable: bool,
}

impl Samples {
    fn start(&mut self) {
        self.enable = true;
        self.disable = true;
    }

    fn take(&mut self, task: &str) -> bool {
        std::mem::take(if task == TASK_ENABLE {
            &mut self.enable
        } else {
            &mut self.disable
        })
    }
}

#[cfg(windows)]
static SAMPLES: parking_lot::Mutex<Samples> = parking_lot::Mutex::new(Samples {
    enable: false,
    disable: false,
});

#[cfg(windows)]
pub(crate) fn session_started() {
    SAMPLES.lock().start();
}

impl Submission {
    /// Check at the last opportunity after waiting for Task Scheduler.
    /// A timed-out worker cannot use a later, unrelated Start to submit.
    fn begin_if(&self, wanted: impl FnOnce() -> bool) -> Result<(), TaskOutcome> {
        if !wanted() {
            return Err(TaskOutcome::Cancelled);
        }
        self.begin().then_some(()).ok_or(TaskOutcome::Rejected)
    }

    fn begin(&self) -> bool {
        !self.taken.swap(true, Ordering::SeqCst)
    }

    #[cfg(windows)]
    pub(super) fn report(&self, task: &str, outcome: TaskOutcome) {
        let Some(at) = self.timed.get() else { return };
        let direction = if task == TASK_ENABLE {
            "enable"
        } else {
            "disable"
        };
        let result = match outcome {
            TaskOutcome::Done => "done",
            TaskOutcome::Queued => "queued",
            TaskOutcome::TimedOut => "timeout",
            _ => "failed",
        };
        let ms = at.elapsed().as_millis();
        tracing::info!("display_switch {direction}_ms={ms} result={result}");
    }

    pub(super) fn expire(&self) -> TaskOutcome {
        if self.begin() {
            TaskOutcome::Rejected
        } else {
            TaskOutcome::TimedOut
        }
    }
}

pub(super) fn missing(before_run: bool) -> TaskOutcome {
    if before_run {
        TaskOutcome::MissingBeforeRun
    } else {
        TaskOutcome::Missing
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Disabled,
    Queued,
    Ready,
    Running,
    Unknown,
}

impl State {
    fn busy(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    fn timeout(self) -> TaskOutcome {
        if self == Self::Queued {
            TaskOutcome::Queued
        } else {
            TaskOutcome::TimedOut
        }
    }
}

fn completed(task: &str, result: i32, state: State) -> TaskOutcome {
    match result {
        0 => TaskOutcome::Done,
        _ if task == TASK_DISABLE && matches!(state, State::Disabled | State::Ready) => {
            TaskOutcome::Rejected
        }
        code => TaskOutcome::Failed(crate::vdd_device::DeviceState::from_task_result(
            code.into(),
        )),
    }
}

/// Share one budget across both directions. Return the very registration
/// we saw idle, so a replacement can't slip in between the check and Run.
fn idle<T>(
    task: &'static str,
    mut lookup: impl FnMut(&str) -> Result<Option<(T, State)>, TaskOutcome>,
    mut elapsed: impl FnMut() -> Duration,
    mut sleep: impl FnMut(Duration),
) -> Result<T, TaskOutcome> {
    let other = if task == TASK_ENABLE {
        TASK_DISABLE
    } else {
        TASK_ENABLE
    };
    for name in [other, task] {
        loop {
            let Some((registration, state)) = lookup(name)? else {
                if name == task {
                    return Err(missing(true));
                }
                break;
            };
            if !state.busy() {
                if name == task {
                    return Ok(registration);
                }
                break;
            }
            let limit = if task == TASK_ENABLE && name == TASK_DISABLE {
                RECONNECT
            } else {
                PREVIOUS
            };
            if elapsed() >= limit {
                tracing::warn!(name, ?state, "Previous VDD task timed out");
                return Err(TaskOutcome::Rejected);
            }
            sleep(POLL);
        }
    }
    unreachable!("requested task was last")
}

#[cfg(windows)]
pub(super) use windows_task::{enable_finished, pending, run, stop_pending};

#[cfg(windows)]
mod windows_task {
    use super::*;
    use std::time::Instant;
    use windows::core::{Result, BSTR, HRESULT, VARIANT};
    use windows::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_TIMEOUT, SCHED_E_TASK_NOT_RUNNING, VARIANT_BOOL,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::System::TaskScheduler::{
        ITaskFolder, ITaskService, TaskScheduler, TASK_STATE, TASK_STATE_DISABLED,
        TASK_STATE_QUEUED, TASK_STATE_READY, TASK_STATE_RUNNING,
    };

    // A registration is not an instance: never stop another invocation
    // under the same name, even after an update or a host handoff.
    static PENDING: parking_lot::Mutex<Option<(&'static str, String)>> =
        parking_lot::Mutex::new(None);

    pub(in crate::vdd) fn enable_finished() -> bool {
        // SAFETY: The caller uses a fresh, time-limited worker.
        unsafe {
            let Ok((_apartment, folder)) = connect() else {
                return false;
            };
            let Ok(task) = folder.GetTask(&BSTR::from(TASK_ENABLE)) else {
                return false;
            };
            matches!(task.State(), Ok(TASK_STATE_READY)) && matches!(task.LastTaskResult(), Ok(0))
        }
    }

    pub(in crate::vdd) fn pending() -> bool {
        PENDING.lock().is_some()
    }

    pub(in crate::vdd) fn stop_pending() {
        use crate::stall::{self, Call, Limits};
        let Some((task, id)) = PENDING.lock().clone() else {
            return;
        };
        let call = if task == TASK_ENABLE {
            Call::VddEnable
        } else {
            Call::VddDisable
        };
        let limit = Duration::from_secs(2);
        let deadline = Instant::now() + limit;
        let stop = move || -> Result<()> {
            // SAFETY: All interfaces are local to this apartment.
            unsafe {
                let (_apartment, folder) = connect()?;
                let instances = folder.GetTask(&BSTR::from(task))?.GetInstances(0)?;
                for i in 1..=instances.Count()? {
                    let instance = instances.get_Item(&VARIANT::from(i))?;
                    if instance.InstanceGuid()? != id {
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(windows::core::Error::from_hresult(HRESULT::from_win32(
                            ERROR_TIMEOUT.0,
                        )));
                    }
                    instance.Stop()?;
                    loop {
                        if Instant::now() >= deadline {
                            return Err(windows::core::Error::from_hresult(HRESULT::from_win32(
                                ERROR_TIMEOUT.0,
                            )));
                        }
                        match instance.Refresh() {
                            Err(e) if e.code() == SCHED_E_TASK_NOT_RUNNING => break,
                            result => result?,
                        }
                        if !State::from(instance.State()?).busy() {
                            break;
                        }
                        std::thread::sleep(POLL);
                    }
                }
            }
            let mut pending = PENDING.lock();
            if pending.as_ref().is_some_and(|(_, key)| *key == id) {
                *pending = None;
            }
            Ok(())
        };
        match stall::run_on(
            stall::lanes(),
            call,
            Limits { warn: limit, limit },
            stop,
            || {},
        ) {
            Ok(Ok(())) => tracing::info!(task, "Previous display task finished or stopped"),
            Ok(Err(e)) => {
                tracing::warn!(task, code = ?e.code(), "Could not stop the previous display task")
            }
            Err(_) => tracing::warn!(
                task,
                "Could not confirm that the previous display task stopped"
            ),
        }
    }

    const ACTION: Duration = Duration::from_secs(15);

    impl From<TASK_STATE> for State {
        fn from(state: TASK_STATE) -> Self {
            match state {
                TASK_STATE_DISABLED => Self::Disabled,
                TASK_STATE_QUEUED => Self::Queued,
                TASK_STATE_READY => Self::Ready,
                TASK_STATE_RUNNING => Self::Running,
                _ => Self::Unknown,
            }
        }
    }

    fn before_run_error(name: &str, error: windows::core::Error) -> TaskOutcome {
        tracing::warn!(name, code = ?error.code(), "Could not read the display task");
        TaskOutcome::Rejected
    }

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    unsafe fn connect() -> Result<(Apartment, ITaskFolder)> {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let apartment = Apartment;
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        service.Connect(&empty, &empty, &empty, &empty)?;
        Ok((apartment, service.GetFolder(&BSTR::from("\\"))?))
    }

    pub(in crate::vdd) fn run(
        task: &'static str,
        started: Instant,
        submission: &Submission,
        wanted: impl Fn() -> bool,
    ) -> TaskOutcome {
        // Never launch the other direction while an abandoned Run can
        // still submit. An abandoned status read cannot submit again.
        static SUBMIT: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        if SUBMIT.is_locked() {
            return TaskOutcome::Rejected;
        }
        let mut submitted = false;
        let mut request = || -> Result<TaskOutcome> {
            // SAFETY: All interfaces are local to this worker. COM is
            // uninitialized only after their last reference is released.
            unsafe {
                let (_apartment, folder) = connect()?;
                let empty = VARIANT::default();
                let connected = started.elapsed();
                let waiting = Instant::now();
                let registration = idle(
                    task,
                    |name| match folder.GetTask(&BSTR::from(name)) {
                        Ok(reg) => match reg.State() {
                            Ok(state) => Ok(Some((reg, State::from(state)))),
                            Err(e) => Err(before_run_error(name, e)),
                        },
                        Err(e) if e.code() == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) => {
                            Ok(None)
                        }
                        Err(e) => Err(before_run_error(name, e)),
                    },
                    || waiting.elapsed(),
                    std::thread::sleep,
                );
                let registered = match registration {
                    Ok(reg) => reg,
                    Err(outcome) => return Ok(outcome),
                };
                let mut allowed = VARIANT_BOOL::default();
                registered
                    .Definition()?
                    .Settings()?
                    .AllowDemandStart(&mut allowed)?;
                if !registered.Enabled()?.as_bool() || !allowed.as_bool() {
                    return Ok(TaskOutcome::Rejected);
                }
                let Some(turn) = SUBMIT.try_lock() else {
                    return Ok(TaskOutcome::Rejected);
                };
                if let Err(why) = submission.begin_if(&wanted) {
                    return Ok(why);
                }
                let ready = started.elapsed();
                if SAMPLES.lock().take(task) {
                    let _ = submission.timed.set(Instant::now());
                }
                submitted = true;
                let running = registered.Run(&empty)?;
                let sent = started.elapsed();
                // A status read can outlive the host's wait. Once Run returned,
                // allow cleanup and do not overwrite its instance on a late read.
                static LAST_RUN: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let serial = LAST_RUN.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
                drop(turn);
                let id = running
                    .InstanceGuid()
                    .ok()
                    .map(|guid| guid.to_string())
                    .filter(|id| !id.is_empty());
                {
                    let mut pending = PENDING.lock();
                    if LAST_RUN.load(Ordering::SeqCst) == serial {
                        *pending = id.as_ref().map(|key| (task, key.clone()));
                    }
                }
                let deadline = Instant::now() + ACTION;
                loop {
                    match running.Refresh() {
                        Err(e) if e.code() == SCHED_E_TASK_NOT_RUNNING => break,
                        result => result?,
                    }
                    let state = State::from(running.State()?);
                    if !state.busy() {
                        break;
                    }
                    if Instant::now() >= deadline {
                        return Ok(state.timeout());
                    }
                    std::thread::sleep(POLL);
                }
                {
                    let mut pending = PENDING.lock();
                    if pending.as_ref().map(|(_, key)| key) == id.as_ref() {
                        *pending = None;
                    }
                }
                let finished = folder.GetTask(&BSTR::from(task))?;
                let result = finished.LastTaskResult()?;
                let state = if result != 0 && task == TASK_DISABLE {
                    finished.State().map(State::from).unwrap_or(State::Unknown)
                } else {
                    State::Unknown
                };
                tracing::debug!(
                    task,
                    result,
                    scheduler_ms = connected.as_millis() as u64,
                    previous_ms = (ready - connected).as_millis() as u64,
                    submit_ms = (sent - ready).as_millis() as u64,
                    action_ms = (started.elapsed() - sent).as_millis() as u64,
                    "Time spent starting and waiting for the display task"
                );
                Ok(completed(task, result, state))
            }
        };
        match request() {
            Ok(outcome) => outcome,
            Err(error) => {
                let code = error.code();
                tracing::warn!(task, submitted, ?code, "Could not run the display task");
                if code == HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0) {
                    missing(!submitted)
                } else if submitted {
                    TaskOutcome::Failed(None)
                } else {
                    TaskOutcome::Rejected
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vdd_device::DeviceState;

    #[test]
    fn two_previous_runs_get_one_wait_and_only_the_requested_registration_is_required() {
        use std::cell::Cell;
        let now = Cell::new(Duration::ZERO);
        let mut reads = vec![];
        let ready = idle(
            TASK_ENABLE,
            |name| {
                reads.push(name.to_owned());
                let state = match reads.len() {
                    1 => State::Queued,
                    3 => State::Running,
                    _ => State::Ready,
                };
                Ok(Some((reads.len(), state)))
            },
            || now.get(),
            |n| now.set(now.get() + n),
        );
        assert_eq!(ready, Ok(4));
        assert_eq!(
            reads,
            [TASK_DISABLE, TASK_DISABLE, TASK_ENABLE, TASK_ENABLE]
        );
        assert_eq!(now.get(), POLL * 2);
        for absent in [TASK_ENABLE, TASK_DISABLE] {
            let ready = idle(
                TASK_DISABLE,
                |name| Ok((name != absent).then_some((1, State::Ready))),
                || Duration::ZERO,
                |_| unreachable!(),
            );
            assert_eq!(
                ready,
                if absent == TASK_ENABLE {
                    Ok(1)
                } else {
                    Err(TaskOutcome::MissingBeforeRun)
                }
            );
        }
        now.set(Duration::ZERO);
        let ready = idle(
            TASK_DISABLE,
            |name| {
                Ok(Some((
                    (),
                    if name == TASK_ENABLE && now.get() >= PREVIOUS / 2 {
                        State::Ready
                    } else {
                        State::Running
                    },
                )))
            },
            || now.get(),
            |n| now.set(now.get() + n),
        );
        assert_eq!(ready, Err(TaskOutcome::Rejected));
        assert_eq!(now.get(), PREVIOUS);
    }

    #[test]
    fn a_disable_that_finishes_after_the_first_wait_allows_one_enable() {
        use std::cell::Cell;
        for end in [PREVIOUS + Duration::from_secs(1), RECONNECT + POLL] {
            let clock = Cell::new(Duration::ZERO);
            let ready = idle(
                TASK_ENABLE,
                |name| {
                    let state = if name == TASK_DISABLE && clock.get() < end {
                        State::Running
                    } else {
                        State::Ready
                    };
                    Ok(Some((name.to_string(), state)))
                },
                || clock.get(),
                |delay| clock.set(clock.get() + delay),
            );
            if end <= RECONNECT {
                assert_eq!(ready.as_deref(), Ok(TASK_ENABLE));
            } else {
                assert_eq!(ready, Err(TaskOutcome::Rejected));
            }
            assert_eq!(clock.get(), end.min(RECONNECT));
        }
    }

    #[test]
    fn stop_during_the_wait_for_a_previous_driver_task_prevents_submission() {
        let mut waiting = true;
        let mut wanted = true;
        idle(
            TASK_ENABLE,
            |_| {
                let state = if std::mem::take(&mut waiting) {
                    State::Running
                } else {
                    State::Ready
                };
                Ok(Some(((), state)))
            },
            || Duration::ZERO,
            |_| wanted = false,
        )
        .unwrap();
        let submission = Submission::default();
        assert_eq!(submission.begin_if(|| wanted), Err(TaskOutcome::Cancelled));
        assert_eq!(submission.expire(), TaskOutcome::Rejected);
        assert_eq!(submission.begin_if(|| true), Err(TaskOutcome::Rejected));
    }

    #[test]
    fn one_sample_per_direction_even_if_the_session_ends_before_release() {
        let mut samples = Samples::default();
        assert!(!samples.take(TASK_DISABLE), "startup is outside a session");
        for _ in 0..2 {
            samples.start();
            assert!(samples.take(TASK_ENABLE));
            assert!(!samples.take(TASK_ENABLE));
            assert!(samples.take(TASK_DISABLE));
            assert!(!samples.take(TASK_DISABLE));
        }
    }

    #[test]
    fn an_abandoned_connection_cannot_submit_and_an_abandoned_run_can_finish() {
        let call = Submission::default();
        assert_eq!(call.expire(), TaskOutcome::Rejected);
        assert!(!call.begin());
        let call = Submission::default();
        assert!(call.begin());
        assert_eq!(call.expire(), TaskOutcome::TimedOut);
        assert!(!call.begin());
    }

    #[test]
    fn queued_and_running_instances_still_need_a_result() {
        assert!(State::Queued.busy());
        assert!(State::Running.busy());
        assert_eq!(State::Queued.timeout(), TaskOutcome::Queued);
        assert_eq!(State::Running.timeout(), TaskOutcome::TimedOut);
        for state in [State::Ready, State::Disabled, State::Unknown] {
            assert!(!state.busy());
        }
    }

    #[test]
    fn only_an_idle_failed_disable_is_a_confirmed_rejection() {
        for state in [State::Ready, State::Disabled] {
            assert_eq!(completed(TASK_DISABLE, 1, state), TaskOutcome::Rejected);
        }
        for state in [State::Running, State::Queued, State::Unknown] {
            assert_eq!(completed(TASK_DISABLE, 1, state), TaskOutcome::Failed(None));
        }
        assert_eq!(completed(TASK_ENABLE, 0, State::Ready), TaskOutcome::Done);
        for (code, device) in [
            (2, DeviceState::Missing),
            (5, DeviceState::NoMonitor),
            (143, DeviceState::Problem(43)),
        ] {
            assert_eq!(
                completed(TASK_ENABLE, code, State::Ready),
                TaskOutcome::Failed(Some(device))
            );
        }
    }
}
