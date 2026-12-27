//! Pipeline supervisor v2: owns the pipeline thread across restarts, watches
//! stage health, auto-restarts crashed/wedged generations with backoff, and
//! brakes restart storms into an explicit Failed state. A stream port held
//! by another program is not a failure: the supervisor waits for it.
//!
//! The state machine is pure (injected clock, message-driven) so every rule
//! is unit-testable; the thin runtime loop at the bottom does the actual
//! spawning/joining.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eternal_wire::v2::control::{MODE_MIRROR, MODE_SECOND_SCREEN, MODE_TABLET};
use tracing::{error, info, warn};

use crate::control::{SharedControl, SupervisorCommand};
use crate::gpu::GpuInfo;
use crate::stats::{PipelineStats, PIPELINE_STATS};
use crate::transport::session::{NotStreaming, StageFailure, StreamStop};
use crate::transport::standby::Standby;

/// The current pipeline generation. Stage health reports carry the generation
/// they belong to; anything from an older generation is ignored (a "poisoned"
/// zombie thread can never confuse the supervisor about the live pipeline).
pub static CURRENT_GENERATION: AtomicU64 = AtomicU64::new(0);

/// True while `generation` is still the live one.
///
/// Stage threads are detached, so one blocked in a long driver call (the
/// virtual-display attach poll, the ACCESS_LOST retry ladder) can outlive its
/// generation. `shared.running` is process-wide and gets re-armed for the NEXT
/// generation, so a straggler that only checked that flag would wake up and
/// keep running forever — two capture loops fighting over a DXGI duplication
/// only one can own, while its heartbeats masked the watchdog that would have
/// noticed.
pub fn generation_is_current(generation: u64) -> bool {
    CURRENT_GENERATION.load(Ordering::SeqCst) == generation
}

/// How a pipeline writes what outlives it: the stats, and the shared state
/// the window, the iPad and the next pipeline read. A stage can sit in a
/// driver call until long after its pipeline stopped or was replaced, and
/// must not write what it comes back with. [`Self::publish`] checks that
/// under the stats lock, which [`advance_generation`] takes too, so a write
/// lands before the next pipeline starts or not at all.
#[derive(Clone, Copy)]
pub(crate) struct Publisher<'a> {
    pub(crate) shared: &'a SharedControl,
    pub(crate) generation: u64,
    pub(crate) stats: &'a parking_lot::Mutex<PipelineStats>,
}

impl<'a> Publisher<'a> {
    pub(crate) fn new(shared: &'a SharedControl, generation: u64) -> Self {
        Self {
            shared,
            generation,
            stats: &PIPELINE_STATS,
        }
    }

    /// Runs `write` while the pipeline runs; None, and nothing written, once
    /// it is over. The stats lock is always the last one taken: whoever holds
    /// it locks nothing else, makes no driver call and does not log, as the
    /// window and every stage wait on it. So lock what `write` changes before
    /// calling this.
    pub(crate) fn publish<R>(&self, write: impl FnOnce(&mut PipelineStats) -> R) -> Option<R> {
        let mut stats = self.stats.lock();
        // Stop and Restart mark the stats before they turn `running` off.
        let live = stats.pipeline_running
            && self.shared.running.load(Ordering::SeqCst)
            && generation_is_current(self.generation);
        live.then(|| write(&mut stats))
    }
}

#[cfg(test)]
impl<'a> Publisher<'a> {
    /// A running pipeline's, with stats of its own.
    pub(crate) fn live(shared: &'a SharedControl) -> Self {
        shared.running.store(true, Ordering::SeqCst);
        let stats = Box::leak(Box::new(parking_lot::Mutex::new(PipelineStats::default())));
        stats.lock().mark_pipeline_started();
        Self {
            shared,
            generation: CURRENT_GENERATION.load(Ordering::SeqCst),
            stats,
        }
    }

    /// The same pipeline once another one replaced it: `running` is on
    /// again, for that one.
    pub(crate) fn replaced(self) -> Self {
        Self {
            generation: self.generation.wrapping_sub(1),
            ..self
        }
    }
}

/// Held by the tests that run the encode loop, which writes the one
/// [`PIPELINE_STATS`].
#[cfg(test)]
pub(crate) static ENCODE_LOOP_TEST: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// The next pipeline's generation. Every write of a pipeline checks its own
/// under the stats lock (see [`Publisher`]).
fn advance_generation(stats: &parking_lot::Mutex<PipelineStats>, current: &AtomicU64) -> u64 {
    let _stats = stats.lock();
    current.fetch_add(1, Ordering::SeqCst) + 1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Capture,
    Encoder,
    Transport,
    Audio,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageOutcome {
    /// Clean exit (stop requested, channel closed).
    Completed,
    /// The stage died with an error while the pipeline was supposed to run.
    Failed(String),
    /// The transport could not bind the stream port: another program holds
    /// it. Taken after the supervisor's own check found it free.
    PortInUse,
    /// The user stopped sharing the screen in macOS' own menu.
    StoppedByUser,
}

#[derive(Debug)]
pub enum SupMsg {
    Command(SupervisorCommand),
    Health {
        generation: u64,
        stage: Stage,
        outcome: StageOutcome,
    },
}

/// Auto-restart policy: exponential backoff, and a rolling-window storm brake.
const BACKOFF_BASE: Duration = Duration::from_millis(500);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
const STORM_WINDOW: Duration = Duration::from_secs(60);
const STORM_LIMIT: usize = 6;
/// The pause between tries on a Mac once the storm brake gave up on a stream
/// a device was watching.
const SLOW_RETRY: Duration = Duration::from_secs(60);

/// The supervisor looks at the stage heartbeats every 250 ms. A longer gap
/// between two looks means this process did not run in between: the PC
/// slept or hibernated (Windows' monotonic clock counts the time asleep), or
/// the whole host was starved. Heartbeats stamped before such a gap say
/// nothing about whether a stage is wedged.
const WATCH_GAP_MS: u64 = 2_000;

/// After such a gap the stages get this long before the watchdog judges
/// them. Waking displays and drivers can hold capture for seconds while
/// nothing is wrong; a stage still silent after it is restarted then.
const WAKE_GRACE_MS: u64 = 10_000;

/// Lets integration tests trip the storm brake in milliseconds instead of
/// half a minute: the first backoff, in ms.
#[cfg(feature = "test-hooks")]
pub static TEST_BACKOFF_BASE_MS: AtomicU64 = AtomicU64::new(BACKOFF_BASE.as_millis() as u64);

/// Runs once after a restart command is accepted, before retiring its pipeline.
#[cfg(feature = "test-hooks")]
pub static TEST_BEFORE_RESTART: parking_lot::Mutex<Option<Box<dyn FnOnce() + Send>>> =
    parking_lot::Mutex::new(None);

#[cfg(feature = "test-hooks")]
fn backoff_base() -> Duration {
    Duration::from_millis(TEST_BACKOFF_BASE_MS.load(Ordering::SeqCst))
}

#[cfg(not(feature = "test-hooks"))]
fn backoff_base() -> Duration {
    BACKOFF_BASE
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupervisorState {
    Running {
        generation: u64,
    },
    /// Waiting out a backoff before the next automatic restart.
    BackingOff {
        until: Instant,
        attempt: u32,
    },
    /// Another program holds the stream port; it is checked again at
    /// `next_check`, and the stream starts once it is free.
    WaitingForPort {
        next_check: Instant,
    },
    /// Too many automatic restarts in the window; a manual Start is required.
    Failed {
        reason: String,
        /// The stage that kept failing (a wedge counts as capture).
        stage: Stage,
    },
    Stopped,
    ShutDown,
}

/// The supervisor's status for the home page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamStatus {
    Running,
    Starting,
    Recovering,
    WaitingForPort,
    Stopped,
    ShuttingDown,
}

impl From<&SupervisorState> for StreamStatus {
    fn from(state: &SupervisorState) -> Self {
        match state {
            SupervisorState::Running { .. } => Self::Running,
            SupervisorState::BackingOff { .. } => Self::Recovering,
            SupervisorState::WaitingForPort { .. } => Self::WaitingForPort,
            SupervisorState::Stopped | SupervisorState::Failed { .. } => Self::Stopped,
            SupervisorState::ShutDown => Self::ShuttingDown,
        }
    }
}

/// What the runtime loop must do after an event.
#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    /// Join the current pipeline (bounded) and spawn a fresh generation.
    Restart,
    /// Join the current pipeline; do not respawn.
    StopPipeline,
    /// Spawn a fresh generation (from Stopped/Failed).
    Start,
    /// Join and exit the supervisor loop.
    Shutdown,
}

/// Pure decision core.
pub struct Machine {
    pub state: SupervisorState,
    restarts: Vec<Instant>,
    attempt: u32,
    /// When the watchdog last looked at the live generation's heartbeats.
    watched_ms: Option<u64>,
    /// When the watchdog last found such a gap, during [`WAKE_GRACE_MS`].
    woke_ms: Option<u64>,
    /// On a Mac: a device was there since the stream last ran well. A video
    /// encoder that is stuck for a minute comes back by itself there, so the
    /// storm brake then slows the tries down instead of ending them.
    device_waits: bool,
    /// The storm brake has slowed them down.
    slow: bool,
}

impl Machine {
    pub fn new(initial_generation: u64) -> Self {
        Self {
            state: SupervisorState::Running {
                generation: initial_generation,
            },
            restarts: Vec::new(),
            attempt: 0,
            watched_ms: None,
            woke_ms: None,
            device_waits: false,
            slow: false,
        }
    }

    /// A device is connected to this Mac.
    #[cfg(any(target_os = "macos", test))]
    pub fn a_device_waits(&mut self) {
        self.device_waits = true;
    }

    /// Between two of the slow tries.
    #[cfg(any(target_os = "macos", test))]
    pub fn waits_a_minute(&self) -> bool {
        self.slow && matches!(self.state, SupervisorState::BackingOff { .. })
    }

    pub fn on_command(&mut self, command: &SupervisorCommand) -> Effect {
        match command {
            SupervisorCommand::Restart => match self.state {
                SupervisorState::ShutDown => Effect::None,
                _ => {
                    self.reset_restart_budget();
                    Effect::Restart
                }
            },
            SupervisorCommand::RestartIfOn => match self.state {
                SupervisorState::Running { .. }
                | SupervisorState::BackingOff { .. }
                | SupervisorState::WaitingForPort { .. } => {
                    self.reset_restart_budget();
                    Effect::Restart
                }
                _ => Effect::None,
            },
            SupervisorCommand::RestartStream { generation } => match self.state {
                SupervisorState::Running {
                    generation: live_generation,
                } if live_generation == *generation => {
                    self.reset_restart_budget();
                    Effect::Restart
                }
                _ => {
                    info!(
                        generation,
                        "A stream that no longer runs asked to start again: left as it is"
                    );
                    Effect::None
                }
            },
            SupervisorCommand::Stop => match self.state {
                SupervisorState::Running { .. }
                | SupervisorState::BackingOff { .. }
                | SupervisorState::WaitingForPort { .. } => {
                    self.state = SupervisorState::Stopped;
                    Effect::StopPipeline
                }
                _ => Effect::None,
            },
            SupervisorCommand::Start => match self.state {
                SupervisorState::Stopped
                | SupervisorState::Failed { .. }
                | SupervisorState::WaitingForPort { .. } => {
                    self.reset_restart_budget();
                    Effect::Start
                }
                _ => Effect::None,
            },
            SupervisorCommand::StartFromHeader { .. } => Effect::None,
            SupervisorCommand::Shutdown => {
                self.state = SupervisorState::ShutDown;
                Effect::Shutdown
            }
        }
    }

    pub(crate) fn on_queued_command(
        &mut self,
        command: SupervisorCommand,
        stats: &parking_lot::Mutex<PipelineStats>,
        forget_failures: impl FnOnce(),
    ) -> Effect {
        let command = match command {
            SupervisorCommand::StartFromHeader { restart, attempt } => {
                if stats.lock().stream_start_attempt != attempt {
                    // A superseded Restart still resets the failure budget.
                    if restart && self.state != SupervisorState::ShutDown {
                        self.reset_restart_budget();
                    }
                    return Effect::None;
                }
                if restart {
                    SupervisorCommand::Restart
                } else {
                    SupervisorCommand::Start
                }
            }
            command => command,
        };
        let effect = self.on_command(&command);
        // The user may have updated a driver, as the fallback notice asks.
        // Not at the click: one dropped above leaves the running stream's
        // failures remembered.
        if command == SupervisorCommand::Restart && effect == Effect::Restart {
            forget_failures();
        }
        effect
    }

    fn reset_restart_budget(&mut self) {
        self.attempt = 0;
        self.restarts.clear();
        self.device_waits = false;
        self.slow = false;
    }

    /// A stage from the LIVE generation ended.
    pub fn on_stage_exit(
        &mut self,
        generation: u64,
        stage: Stage,
        outcome: &StageOutcome,
        now: Instant,
    ) -> Effect {
        let SupervisorState::Running {
            generation: live_generation,
        } = self.state
        else {
            return Effect::None;
        };
        if generation != live_generation {
            return Effect::None; // poisoned: an old generation's ghost
        }
        if stage == Stage::Audio {
            if let StageOutcome::Failed(reason) = outcome {
                warn!(
                    reason,
                    "PC audio unavailable for this session; video continues"
                );
            }
            return Effect::None;
        }
        match outcome {
            StageOutcome::Completed => Effect::None,
            StageOutcome::Failed(reason) => self.auto_restart(stage, reason, now),
            // Taken between the check and the bind: check again now.
            StageOutcome::PortInUse => self.wait_for_port(now),
            // As with Stop in the window: only Start brings it back.
            StageOutcome::StoppedByUser => self.on_command(&SupervisorCommand::Stop),
        }
    }

    /// The stream port is held: stop, and check it again at `next_check`.
    /// Not counted as a failure, so a port held for hours never trips the
    /// storm brake.
    pub fn wait_for_port(&mut self, next_check: Instant) -> Effect {
        self.state = SupervisorState::WaitingForPort { next_check };
        Effect::StopPipeline
    }

    /// A watchdog decided the live pipeline is wedged.
    pub fn on_wedged(&mut self, reason: &str, now: Instant) -> Effect {
        if !matches!(self.state, SupervisorState::Running { .. }) {
            return Effect::None;
        }
        self.auto_restart(Stage::Capture, reason, now)
    }

    fn auto_restart(&mut self, stage: Stage, reason: &str, now: Instant) -> Effect {
        self.restarts
            .retain(|at| now.duration_since(*at) < STORM_WINDOW);
        self.slow |= self.device_waits && self.restarts.len() >= STORM_LIMIT;
        if self.slow {
            warn!(
                ?stage,
                reason, "Still failing with a device connected; trying again in a minute"
            );
            self.state = SupervisorState::BackingOff {
                until: now + SLOW_RETRY,
                attempt: self.attempt,
            };
            return Effect::StopPipeline;
        }
        if self.restarts.len() >= STORM_LIMIT {
            let message = format!(
                "{stage:?} failed repeatedly ({} restarts in {}s): {reason}",
                self.restarts.len(),
                STORM_WINDOW.as_secs()
            );
            error!("{message} — giving up until a manual Start");
            self.state = SupervisorState::Failed {
                reason: message,
                stage,
            };
            return Effect::StopPipeline;
        }
        self.restarts.push(now);
        self.attempt += 1;
        let backoff = backoff_base()
            .saturating_mul(1u32 << (self.attempt - 1).min(6))
            .min(BACKOFF_MAX);
        warn!(
            ?stage,
            reason,
            attempt = self.attempt,
            backoff_ms = backoff.as_millis() as u64,
            "Pipeline stage failed — automatic restart scheduled"
        );
        self.state = SupervisorState::BackingOff {
            until: now + backoff,
            attempt: self.attempt,
        };
        Effect::StopPipeline
    }

    /// Called on ticks while backing off or waiting for the port; returns
    /// Start when the wait is over.
    pub fn on_tick(&mut self, now: Instant) -> Effect {
        match self.state {
            SupervisorState::BackingOff { until, .. }
            | SupervisorState::WaitingForPort { next_check: until }
                if now >= until =>
            {
                Effect::Start
            }
            _ => Effect::None,
        }
    }

    pub fn note_started(&mut self, generation: u64) {
        self.state = SupervisorState::Running { generation };
        // Joining the old generation can take seconds; that is no sleep.
        self.watched_ms = None;
        self.woke_ms = None;
    }

    /// A successful stretch of running clears the failure budget.
    pub fn note_healthy(&mut self) {
        self.attempt = 0;
        self.device_waits = false;
        self.slow = false;
    }
}

/// Sends a stage-health report; safe to call from any thread. Reports from
/// stale generations are filtered by the machine.
#[derive(Clone)]
pub struct HealthReporter {
    tx: mpsc::Sender<SupMsg>,
    generation: u64,
}

impl HealthReporter {
    #[cfg(test)]
    pub(crate) fn new(tx: mpsc::Sender<SupMsg>, generation: u64) -> Self {
        Self { tx, generation }
    }

    pub fn stage_exited(&self, stage: Stage, outcome: StageOutcome) {
        let _ = self.tx.send(SupMsg::Health {
            generation: self.generation,
            stage,
            outcome,
        });
    }
}

/// The runtime loop: health-driven auto-restarts, bounded joins, watchdogs,
/// and Start/Stop support. Consumes the public `SupervisorCommand` channel
/// (GUI + transport) by forwarding it into the internal health channel.
pub fn run(
    listen_port: u16,
    mut shared: SharedControl,
    mut gpu_info: GpuInfo,
    command_tx: mpsc::Sender<SupervisorCommand>,
    command_rx: mpsc::Receiver<SupervisorCommand>,
) {
    let (sup_tx, sup_rx) = mpsc::channel::<SupMsg>();
    {
        let forward = sup_tx.clone();
        std::thread::Builder::new()
            .name("supervisor-cmd-forwarder".into())
            .spawn(move || {
                for command in command_rx {
                    if forward.send(SupMsg::Command(command)).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn command forwarder");
    }

    shared.tablet_mode = shared.tablet_requested.load(Ordering::SeqCst);
    let mut generation = advance_generation(&PIPELINE_STATS, &CURRENT_GENERATION);
    let mut machine = Machine::new(generation);
    let mut pipeline = None;
    // A socket already bound to the port is this host's own.
    let ours = shared.stream_socket.lock().is_some();
    if ours || crate::startup::port::check(listen_port) {
        pipeline = Some(spawn_generation(
            generation,
            listen_port,
            shared.clone(),
            gpu_info.clone(),
            sup_tx.clone(),
            command_tx.clone(),
        ));
    } else {
        machine.wait_for_port(Instant::now() + crate::startup::port::RECHECK);
    }
    let mut standby = None;
    settle(&machine, &shared, &mut standby, listen_port);
    let mut healthy_since = Instant::now();
    let mut transport_watch = crate::transport::beat::Watch::default();
    #[cfg(target_os = "macos")]
    let mut speed = crate::power::FullSpeed::new();

    loop {
        let message = sup_rx.recv_timeout(Duration::from_millis(250));
        let now = Instant::now();
        // A stuck transport stays in its generation's thread, which no join
        // can end: this line says where it is stuck.
        transport_watch.check_and_log(&shared.transport_beat, crate::clock::host_now_us() / 1000);

        #[cfg(target_os = "macos")]
        {
            let connected = shared.presence() != crate::control::Presence::Nobody;
            speed.follow(connected);
            if shared.this_mac && connected {
                machine.a_device_waits();
            }
        }

        // A minute of health clears the storm budget.
        if matches!(machine.state, SupervisorState::Running { .. })
            && now.duration_since(healthy_since) > Duration::from_secs(60)
        {
            machine.note_healthy();
            healthy_since = now;
        }

        let effect = match message {
            Ok(SupMsg::Command(command)) => {
                machine.on_queued_command(command, &PIPELINE_STATS, || {
                    crate::encoder::forget_launch_failures();
                    shared.sharp_text.restarted();
                })
            }
            Ok(SupMsg::Health {
                generation: g,
                stage,
                outcome,
            }) => machine.on_stage_exit(g, stage, &outcome, now),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let ticked = machine.on_tick(now);
                if ticked != Effect::None {
                    ticked
                } else if let Some(reason) = wedge_reason(&shared, &mut machine) {
                    machine.on_wedged(&reason, now)
                } else {
                    Effect::None
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };

        if matches!(effect, Effect::Restart | Effect::Start) {
            apply_session_mode(&mut shared);
        }
        finish_pipeline_effect(
            &effect,
            &machine.state,
            &shared,
            &PIPELINE_STATS,
            &mut pipeline,
            generation,
        );
        match effect {
            Effect::None | Effect::StopPipeline => {}
            Effect::Restart | Effect::Start => {
                // The check below binds the port: the standby lets go first.
                if let Some(standby) = standby.take() {
                    standby.stop();
                }
                // Before anything of the new generation starts: a held port
                // leaves capture and the encoder closed while it waits. One
                // the last owner left bound is this host's own.
                let ours = shared.stream_socket.lock().is_some();
                if !ours && !crate::startup::port::check(listen_port) {
                    machine.wait_for_port(now + crate::startup::port::RECHECK);
                    settle(&machine, &shared, &mut standby, listen_port);
                    continue;
                }
                let target_addr = shared.target_addr.lock().to_string();
                crate::audio::restart_stats(&PIPELINE_STATS, |stats| {
                    stats.set_target_addr(target_addr);
                    stats.set_bitrate(shared.abr_current_bps.load(Ordering::SeqCst));
                });
                generation = advance_generation(&PIPELINE_STATS, &CURRENT_GENERATION);
                machine.note_started(generation);
                settle(&machine, &shared, &mut standby, listen_port);
                healthy_since = Instant::now();
                if adopt_late_detection(&mut gpu_info, &shared, crate::gpu::take_late_detection) {
                    let mut stats = PIPELINE_STATS.lock();
                    stats.set_gpu_name(gpu_info.name.clone());
                    stats.set_codec_name(gpu_info.codec_display_name.clone());
                }
                pipeline = Some(spawn_generation(
                    generation,
                    listen_port,
                    shared.clone(),
                    gpu_info.clone(),
                    sup_tx.clone(),
                    command_tx.clone(),
                ));
            }
            Effect::Shutdown => {
                // The port closes as the stream ends, as it always did: a
                // copy that takes over after this one quits binds it.
                shared.stream_socket.lock().take();
                break;
            }
        }
        settle(&machine, &shared, &mut standby, listen_port);
        // Stopped by the user (or given up) while waiting: no notice.
        if !matches!(machine.state, SupervisorState::WaitingForPort { .. }) {
            crate::startup::port::forget();
        }
    }
    if let Some(standby) = standby.take() {
        standby.stop();
    }
    shared.stream_socket.lock().take();
    info!("Supervisor loop ended");
}

/// Swap startup's software facts for what a detection given up on at
/// startup found once it returned (`late`), so this and later pipelines
/// encode on the graphics card. True when they changed.
fn take_late_detection(gpu: &mut GpuInfo, late: impl FnOnce() -> Option<GpuInfo>) -> bool {
    if !gpu.detection_stalled {
        return false;
    }
    let Some(found) = late() else {
        return false;
    };
    info!(
        gpu = %found.name,
        encoder = %found.encoder_name,
        "GPU detection returned after startup went on without it; this pipeline uses its graphics card"
    );
    *gpu = found;
    true
}

/// [`take_late_detection`], and the card it found becomes the one to wake
/// for an iPad that looks for PCs, until the new pipeline's encoder opens
/// and says which it uses.
fn adopt_late_detection(
    gpu: &mut GpuInfo,
    shared: &SharedControl,
    late: impl FnOnce() -> Option<GpuInfo>,
) -> bool {
    if !take_late_detection(gpu, late) {
        return false;
    }
    *shared.wake_adapter.lock() = crate::gpu_wake::wake_adapter_for(&gpu.encoder_name, gpu);
    true
}

/// Makes what iPads hear match `machine`: the session's answer to a HELLO2,
/// and the standby responder on the port while no generation streams.
fn settle(
    machine: &Machine,
    shared: &SharedControl,
    standby: &mut Option<Standby>,
    listen_port: u16,
) {
    // Running is published when the generation starts.
    if !matches!(machine.state, SupervisorState::Running { .. }) {
        PIPELINE_STATS.lock().stream_status = Some(StreamStatus::from(&machine.state));
    }
    #[cfg(target_os = "macos")]
    shared
        .waits_a_minute
        .store(machine.waits_a_minute(), Ordering::SeqCst);
    if !standby_answers(&machine.state) {
        if let Some(standby) = standby.take() {
            standby.stop();
        }
    }
    // Cleared only once the standby has stopped: it never starts a session.
    shared
        .session
        .lock()
        .set_not_streaming(not_streaming(&machine.state, shared));
    if standby_answers(&machine.state) && standby.is_none() {
        *standby = Standby::start(listen_port, shared.clone());
    }
}

/// Whether the standby responder holds the port in `state`. Not while a
/// generation runs, and not while another program holds the port.
fn standby_answers(state: &SupervisorState) -> bool {
    matches!(
        state,
        SupervisorState::BackingOff { .. }
            | SupervisorState::Stopped
            | SupervisorState::Failed { .. }
    )
}

/// What a HELLO2 hears in `state`. Nothing starts streaming by itself after
/// Stop or the storm brake: only Start does.
fn not_streaming(state: &SupervisorState, shared: &SharedControl) -> Option<NotStreaming> {
    use eternal_wire::v2::control::FailedReason;
    match state {
        SupervisorState::Running { .. } => None,
        SupervisorState::BackingOff { .. } | SupervisorState::WaitingForPort { .. } => {
            Some(NotStreaming::Restarting)
        }
        SupervisorState::Stopped | SupervisorState::ShutDown => Some(NotStreaming::Stopped),
        SupervisorState::Failed { stage, .. } => {
            let block = *shared.capture_block.lock();
            Some(NotStreaming::Failed(block.map_or(
                match stage {
                    Stage::Capture | Stage::Audio => FailedReason::Capture,
                    Stage::Encoder => FailedReason::Encoder,
                    Stage::Transport => FailedReason::Transport,
                },
                crate::capture::recovery::CaptureBlock::failed_reason,
            )))
        }
    }
}

/// A normal restart keeps the session, but the iPad can change media policy
/// only through a fresh handshake. Retire the old session while its transport
/// is still there to deliver the reconnect request.
fn apply_session_mode(shared: &mut SharedControl) {
    let tablet = shared.tablet_requested.load(Ordering::SeqCst);
    if shared.tablet_mode != tablet {
        let mode = if tablet {
            MODE_TABLET
        } else if shared.second_screen_chosen() {
            MODE_SECOND_SCREEN
        } else {
            MODE_MIRROR
        };
        let asker = shared.session.lock().screen_asker();
        let state = asker.and_then(|asker| shared.screen_controls.changing_to(asker, mode));
        crate::diagnostics::stop_session(shared, StreamStop::ModeChange(state));
        shared.tablet_mode = tablet;
        // An old capture thread may still be returning from the driver.
        shared.capture_geometry = Default::default();
    }
}

/// Retires the pipeline before waiting on the session or the transport.
pub(crate) fn finish_pipeline_effect(
    effect: &Effect,
    state: &SupervisorState,
    shared: &SharedControl,
    stats: &parking_lot::Mutex<PipelineStats>,
    pipeline: &mut Option<std::thread::JoinHandle<()>>,
    generation: u64,
) {
    #[cfg(feature = "test-hooks")]
    if *effect == Effect::Restart {
        let before_restart = TEST_BEFORE_RESTART.lock().take();
        if let Some(before_restart) = before_restart {
            before_restart();
        }
    }

    let status = match effect {
        Effect::None => return,
        Effect::StopPipeline | Effect::Shutdown => StreamStatus::from(state),
        // Keep Stop available during the automatic recheck of a held port.
        Effect::Start if matches!(state, SupervisorState::WaitingForPort { .. }) => {
            StreamStatus::WaitingForPort
        }
        Effect::Restart | Effect::Start => StreamStatus::Starting,
    };
    {
        let mut stats = stats.lock();
        stats.mark_pipeline_stopped();
        stats.stream_status = Some(status);
        // Invalidate the old Start/Restart buttons in the same critical
        // section as the status change. A click from before Stop must not
        // restart the stream just because no new attempt has begun yet.
        if matches!(effect, Effect::Start | Effect::Restart)
            || (*effect == Effect::StopPipeline && *state == SupervisorState::Stopped)
        {
            stats.stream_start_attempt += 1;
        }
    }
    if *effect != Effect::Shutdown {
        // A HELLO2 the stopping transport still takes hears why.
        let notice = match effect {
            Effect::StopPipeline => not_streaming(state, shared),
            _ => Some(NotStreaming::Restarting),
        };
        shared.session.lock().set_not_streaming(notice);
    }
    let end = match effect {
        Effect::StopPipeline => stop_when_stopped(state),
        _ => None,
    };
    if let Some(why) = end {
        // Queue the goodbye before the transport sees running turn false.
        crate::diagnostics::stop_session(shared, why);
    }
    shared.stop();
    bounded_join(pipeline, generation);
    if end.is_some() {
        // No transport remains to expire the second screen's reconnect grace.
        crate::capture::second_screen::stream_stopped(shared);
        #[cfg(target_os = "macos")]
        crate::capture::stream_stopped();
    }
}

/// How a session ends when the pipeline stops in `state`. Stopped and
/// Failed wait for a manual Start, so the session ends now: kept, it went on
/// unanswered while its iPad lost the signal and every HELLO it sent went
/// unanswered. Stop says the PC ended the session; giving up says connect
/// again, and names the stage in the summary. A backoff or a held port
/// restarts the stream by itself, and its session goes on.
pub(crate) fn stop_when_stopped(state: &SupervisorState) -> Option<StreamStop> {
    match state {
        SupervisorState::Stopped => Some(StreamStop::User),
        SupervisorState::Failed { stage, .. } => Some(StreamStop::GaveUp(match stage {
            Stage::Capture => StageFailure::Capture,
            Stage::Encoder => StageFailure::Encoder,
            Stage::Transport | Stage::Audio => StageFailure::Other,
        })),
        SupervisorState::Running { .. }
        | SupervisorState::BackingOff { .. }
        | SupervisorState::WaitingForPort { .. }
        | SupervisorState::ShutDown => None,
    }
}

/// Watchdog rules over the heartbeat atomics. Only meaningful while Running
/// and after the pipeline has had a moment to warm up.
fn wedge_reason(shared: &SharedControl, machine: &mut Machine) -> Option<String> {
    wedge_reason_at(shared, machine, crate::clock::host_now_us() / 1000)
}

pub(crate) fn wedge_reason_at(
    shared: &SharedControl,
    machine: &mut Machine,
    now_ms: u64,
) -> Option<String> {
    if shared.tablet_mode || !matches!(machine.state, SupervisorState::Running { .. }) {
        machine.watched_ms = None;
        machine.woke_ms = None;
        return None;
    }
    // After a sleep the first look can come before any stage has run again,
    // and every heartbeat looks as old as the sleep: 7 of 10 "capture loop
    // silent" restarts in the field were PCs waking after 3 min to 3.5 h.
    // Give the stages a fresh window instead, with a grace while the
    // displays wake; a real wedge still shows when the grace ends.
    let last_look = machine.watched_ms.replace(now_ms);
    if let Some(gap_ms) = last_look
        .map(|last| now_ms.saturating_sub(last))
        .filter(|&gap| gap > WATCH_GAP_MS)
    {
        info!(
            gap_ms,
            "The host did not run for a while (the PC slept?) — restarting the pipeline watchdog's clock"
        );
        for beat in [
            &shared.hb_capture_loop_ms,
            &shared.hb_capture_frame_ms,
            &shared.hb_encode_frame_ms,
        ] {
            if beat.load(Ordering::Relaxed) > 0 {
                beat.store(now_ms, Ordering::Relaxed);
            }
        }
        machine.woke_ms = Some(now_ms);
        return None;
    }
    if let Some(woke_ms) = machine.woke_ms {
        if now_ms.saturating_sub(woke_ms) < WAKE_GRACE_MS {
            return None;
        }
        machine.woke_ms = None;
    }
    let loop_ms = shared.hb_capture_loop_ms.load(Ordering::Relaxed);
    let frame_ms = shared.hb_capture_frame_ms.load(Ordering::Relaxed);
    let encode_ms = shared.hb_encode_frame_ms.load(Ordering::Relaxed);

    // Capture loop stopped iterating entirely (a wedged AcquireNextFrame /
    // driver call): the loop stamps every iteration including idle timeouts.
    if loop_ms > 0 && now_ms.saturating_sub(loop_ms) > 3_000 {
        return Some(format!(
            "capture loop silent for {}ms",
            now_ms.saturating_sub(loop_ms)
        ));
    }

    // A client is connected but no frame has been produced for 5s. Sound
    // because the idle keepalive guarantees a frame at least every ~750ms
    // while a client is registered. Not while the second screen proves
    // itself: nothing is sent from it until its first image, and a restart
    // here came before its own fallback.
    let client_connected = shared.client_connected();
    if client_connected
        && frame_ms > 0
        && now_ms.saturating_sub(frame_ms) > 5_000
        && !crate::capture::second_screen::proving(shared)
    {
        return Some(format!(
            "no captured frame for {}ms with a client connected",
            now_ms.saturating_sub(frame_ms)
        ));
    }

    // Frames flow but nothing comes out of the encoder: encoder wedged.
    if frame_ms > 0
        && encode_ms > 0
        && frame_ms.saturating_sub(encode_ms) > 3_000
        && now_ms.saturating_sub(encode_ms) > 3_000
    {
        return Some(format!(
            "encoder silent for {}ms while capture advances",
            now_ms.saturating_sub(encode_ms)
        ));
    }
    None
}

fn stream_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    builder.enable_all();
    #[cfg(target_os = "macos")]
    {
        // Repair deadlines apply to transport and the I/O driver as well as
        // capture and encoding. Rust threads do not inherit the parent's QoS.
        crate::capture::timing::set_stream_qos();
        builder.on_thread_start(crate::capture::timing::set_stream_qos);
    }
    builder.build()
}

fn spawn_generation(
    generation: u64,
    listen_port: u16,
    shared: SharedControl,
    gpu_info: GpuInfo,
    sup_tx: mpsc::Sender<SupMsg>,
    command_tx: mpsc::Sender<SupervisorCommand>,
) -> std::thread::JoinHandle<()> {
    shared.running.store(true, Ordering::SeqCst);
    // Give the new generation a full watchdog window. These atomics carry the
    // PREVIOUS generation's timestamps, so without this the wedge check judges
    // a thread that hasn't started yet: capture needing more than 3s to reach
    // its first heartbeat (attaching the virtual display polls for up to 10s,
    // and DXGI init is not instant on every driver) was declared wedged,
    // restarted, and declared wedged again until the storm brake parked the
    // supervisor in Failed — so the extended display could never come up.
    {
        let now_ms = crate::clock::host_now_us() / 1000;
        shared.hb_capture_loop_ms.store(now_ms, Ordering::Relaxed);
        shared.hb_capture_frame_ms.store(now_ms, Ordering::Relaxed);
        shared.hb_encode_frame_ms.store(now_ms, Ordering::Relaxed);
    }
    {
        let target_addr = shared.target_addr.lock().to_string();
        let mut stats = PIPELINE_STATS.lock();
        stats.mark_pipeline_started();
        stats.stream_status = Some(StreamStatus::Running);
        stats.set_bitrate(shared.abr_current_bps.load(Ordering::SeqCst));
        stats.set_target_addr(target_addr);
    }
    let reporter = HealthReporter {
        tx: sup_tx,
        generation,
    };
    std::thread::spawn(move || {
        let rt = match stream_runtime() {
            Ok(rt) => rt,
            Err(error) => {
                reporter.stage_exited(
                    Stage::Transport,
                    StageOutcome::Failed(format!("tokio runtime: {error}")),
                );
                return;
            }
        };
        rt.block_on(async move {
            crate::pipeline::run_pipeline_supervised(
                generation,
                listen_port,
                shared,
                gpu_info,
                command_tx,
                reporter,
            )
            .await;
        });
    })
}

/// Join with a deadline; on timeout, DETACH — the generation counter already
/// poisoned the zombie (its health reports are filtered and its channel sends
/// fail as the new generation's stages replace the endpoints).
fn bounded_join(pipeline: &mut Option<std::thread::JoinHandle<()>>, generation: u64) {
    let Some(handle) = pipeline.take() else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            error!(
                generation,
                "Pipeline generation refused to exit within 5s — detaching (poisoned)"
            );
            return; // handle dropped => detached
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if let Err(panic) = handle.join() {
        error!(generation, ?panic, "Pipeline thread panicked");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_detection_is_used_by_the_next_pipeline_only_after_a_stall() {
        let late = || {
            Some(GpuInfo {
                name: "late".to_string(),
                encoder_name: "h264_amf".to_string(),
                ..GpuInfo::software_fallback()
            })
        };
        // Startup gave up: the next pipeline takes what it found since.
        let mut gpu = GpuInfo {
            detection_stalled: true,
            ..GpuInfo::software_fallback()
        };
        assert!(take_late_detection(&mut gpu, late));
        assert_eq!(
            (
                gpu.name.as_str(),
                gpu.encoder_name.as_str(),
                gpu.detection_stalled
            ),
            ("late", "h264_amf", false)
        );
        // Not returned yet: the processor goes on encoding, still marked.
        let mut gpu = GpuInfo {
            detection_stalled: true,
            ..GpuInfo::software_fallback()
        };
        assert!(!take_late_detection(&mut gpu, || None));
        assert!(gpu.detection_stalled);
        // A detection that answered at startup is never replaced.
        let mut gpu = GpuInfo::software_fallback();
        assert!(!take_late_detection(&mut gpu, late));
        assert_eq!(gpu.name, "Software");
    }
    #[test]
    fn tablet_switch_retires_the_session_and_only_skips_media_watchdogs() {
        use eternal_wire::v2::control::{parse_control, ByeReason, ControlMessage};
        let (mut shared, id) = crate::transport::test_session(0);
        shared.running.store(true, Ordering::SeqCst);
        apply_session_mode(&mut shared);
        assert_eq!(shared.session.lock().session_id(), Some(id));
        let old_geometry = shared.capture_geometry.clone();
        shared.tablet_requested.store(true, Ordering::SeqCst);
        apply_session_mode(&mut shared);
        assert!(shared.tablet_mode);
        assert!(!shared.client_connected());
        assert!(!std::sync::Arc::ptr_eq(
            &old_geometry,
            &shared.capture_geometry
        ));
        let goodbye = shared.session.lock().take_goodbye().unwrap();
        assert_eq!(goodbye.state, None, "it has no screen controls");
        let (header, message) = parse_control(&goodbye.bye).unwrap();
        assert_eq!(header.session_id, id);
        assert_eq!(message, ControlMessage::Bye(ByeReason::Error));
        let mut machine = Machine::new(1);
        shared.hb_capture_loop_ms.store(1, Ordering::Relaxed);
        assert!(wedge_reason_at(&shared, &mut machine, 10_000).is_none());
        shared.tablet_requested.store(false, Ordering::SeqCst);
        apply_session_mode(&mut shared);
        assert!(!shared.tablet_mode);
        assert!(wedge_reason_at(&shared, &mut machine, 10_001).is_some());
    }

    /// The window tells the iPad about a new mode at its next pass, which can
    /// come after the session has ended for it. So the goodbye says it too:
    /// without it the iPad takes the end for a lost PC.
    #[test]
    fn a_session_that_ends_for_another_mode_says_which_one_first() {
        use crate::control::CaptureTarget;
        use eternal_wire::v2::control::{
            parse_control, ByeReason, ControlMessage, ScreenState, FEATURE_SCREEN_CONTROLS,
            SCREEN_MODE,
        };
        let ends = |shared: &mut SharedControl, was: u8| {
            shared.screen_controls.attach(|| {});
            let before = ScreenState {
                mode: was,
                side: 2,
                ..Default::default()
            };
            shared.screen_controls.tell(before, &[]);
            apply_session_mode(shared);
            let goodbye = shared.session.lock().take_goodbye().unwrap();
            let (first, message) = parse_control(&goodbye.state.expect("the mode")).unwrap();
            let ControlMessage::ScreenState(state) = message else {
                panic!("not the screen's state: {message:?}");
            };
            let (last, bye) = parse_control(&goodbye.bye).unwrap();
            assert_eq!(bye, ControlMessage::Bye(ByeReason::Error));
            assert_eq!(first.session_id, last.session_id);
            assert!(first.msg_seq < last.msg_seq);
            assert_eq!((state.busy, state.side), (1 << SCREEN_MODE, 2));
            state.mode
        };
        let (mut shared, _) = crate::transport::test_session(FEATURE_SCREEN_CONTROLS);
        shared.tablet_requested.store(true, Ordering::SeqCst);
        assert_eq!(ends(&mut shared, MODE_MIRROR), MODE_TABLET);

        for (target, mode) in [
            (CaptureTarget::VirtualExtended, MODE_SECOND_SCREEN),
            (CaptureTarget::PrimaryAuto, MODE_MIRROR),
        ] {
            let (mut shared, _) = crate::transport::test_session(FEATURE_SCREEN_CONTROLS);
            shared.tablet_mode = true;
            *shared.capture_target.lock() = target;
            assert_eq!(ends(&mut shared, MODE_TABLET), mode);
        }
    }

    #[test]
    fn an_adopted_late_detection_becomes_the_card_to_wake() {
        let shared = SharedControl::new(0, 8_000_000);
        // Startup gave up and encodes on the CPU: nothing to wake.
        let mut gpu = GpuInfo {
            detection_stalled: true,
            ..GpuInfo::software_fallback()
        };
        assert!(!adopt_late_detection(&mut gpu, &shared, || None));
        assert_eq!(*shared.wake_adapter.lock(), None);
        let late = || {
            Some(GpuInfo {
                encoder_name: "h264_amf".to_string(),
                adapter_index: 1,
                ..GpuInfo::software_fallback()
            })
        };
        assert!(adopt_late_detection(&mut gpu, &shared, late));
        assert_eq!(*shared.wake_adapter.lock(), Some(1));
    }

    #[test]
    fn a_pipeline_publishes_nothing_once_it_is_stopped_or_replaced() {
        let shared = SharedControl::new(0, 8_000_000);
        let live = Publisher::live(&shared);
        let codec = |publisher: Publisher, name: &str| {
            publisher
                .publish(|stats| stats.set_codec_name(name))
                .is_some()
        };
        assert!(codec(live, "live"));
        assert!(!codec(live.replaced(), "replaced"));
        assert_eq!(live.stats.lock().codec_name, "live");
        // Stop marks the stats, and turns `running` off a little later.
        live.stats.lock().mark_pipeline_stopped();
        assert!(!codec(live, "marked stopped"));
        live.stats.lock().mark_pipeline_started();
        // Stopped, and no other pipeline started yet.
        shared.running.store(false, Ordering::SeqCst);
        assert!(!codec(live, "stopped"));
        assert_eq!(live.stats.lock().codec_name, "live");
    }

    /// Runs `call` on another thread while `held` is locked, long enough for
    /// it to wait on that, then does `meanwhile` and unlocks.
    fn while_locked<G, R: Send>(
        held: G,
        call: impl FnOnce() -> R + Send,
        meanwhile: impl FnOnce(),
    ) -> R {
        std::thread::scope(|scope| {
            let (starts, started) = mpsc::channel();
            let caller = scope.spawn(move || {
                starts.send(()).unwrap();
                call()
            });
            started.recv().unwrap();
            std::thread::sleep(Duration::from_millis(100));
            meanwhile();
            drop(held);
            caller.join().unwrap()
        })
    }

    #[test]
    fn a_write_that_waited_for_the_stats_checks_its_pipeline_after_the_wait() {
        let shared = SharedControl::new(0, 8_000_000);
        let live = Publisher::live(&shared);
        let written = while_locked(
            live.stats.lock(),
            || live.publish(|_| ()),
            || shared.running.store(false, Ordering::SeqCst),
        );
        assert_eq!(written, None);
    }

    #[test]
    fn the_next_generation_waits_for_a_write_under_way() {
        let stats = parking_lot::Mutex::new(PipelineStats::default());
        let current = AtomicU64::new(7);
        let next = while_locked(
            stats.lock(),
            || advance_generation(&stats, &current),
            || assert_eq!(current.load(Ordering::SeqCst), 7),
        );
        assert_eq!(next, 8);
    }

    /// The window and every stage wait on the stats lock, so a pipeline that
    /// waits for another lock must not hold it meanwhile.
    #[test]
    fn a_pipeline_locks_the_stats_last() {
        use crate::capture::{reconcile_virtual_display, recovery, second_screen};
        use crate::control::CaptureTarget;

        let shared = SharedControl::new(0, 8_000_000);
        let live = Publisher::live(&shared);
        let free = |what: &'static str| {
            move || assert!(live.stats.try_lock().is_some(), "waits for {what}")
        };
        let block = recovery::CaptureBlock::SecureDesktop;
        while_locked(
            shared.capture_block.lock(),
            || recovery::note_capture_blocked(live, block),
            free("the capture block"),
        );
        while_locked(
            shared.gpu_refused_since.lock(),
            || recovery::note_capture_resumed(live),
            free("the refusal's start"),
        );
        while_locked(
            shared.vdd_status.lock(),
            || reconcile_virtual_display(&CaptureTarget::PrimaryAuto, live),
            free("the second screen's status"),
        );
        while_locked(
            shared.second_screen.lock(),
            || second_screen::note_detached(live),
            free("the second screen"),
        );
        while_locked(
            shared.wake_adapter.lock(),
            || {
                let gpu = GpuInfo::software_fallback();
                crate::encoder::note_encoder_opened(
                    live,
                    "libx264",
                    60,
                    &gpu,
                    Some(crate::encoder::OnProcessor::StandsIn),
                )
            },
            free("the card to wake"),
        );
    }

    #[test]
    fn a_late_fallback_cannot_publish_while_the_supervisor_waits_for_the_session() {
        use crate::encoder::{note_encoder_opened, run_delayed_fallback};
        use crate::transport::test_stream_config;
        use eternal_wire::v2::control::{CODEC_HEVC, STREAM_FLAG_SOFTWARE_ENCODER};

        let _alone = ENCODE_LOOP_TEST.lock();
        let generation = CURRENT_GENERATION.load(Ordering::SeqCst);
        let stats = &*PIPELINE_STATS;
        let previous = stats.lock().clone();
        for (stop, preferred_open_pending) in [
            Some(SupervisorCommand::Stop),
            None,
            Some(SupervisorCommand::RestartStream { generation }),
        ]
        .into_iter()
        .flat_map(|stop| [false, true].map(|pending| (stop, pending)))
        {
            let shared = SharedControl::new(0, 8_000_000);
            let mut machine = Machine::new(generation);
            let gpu = GpuInfo {
                encoder_name: "h264_nvenc".into(),
                adapter_index: 1,
                ..GpuInfo::software_fallback()
            };
            shared.running.store(true, Ordering::SeqCst);
            stats.lock().mark_pipeline_started();

            std::thread::scope(|scope| {
                let (opened, opening) = mpsc::channel();
                let (release, pending) = mpsc::channel();
                let worker_shared = shared.clone();
                let worker = scope.spawn(move || {
                    run_delayed_fallback(worker_shared, generation, preferred_open_pending, || {
                        opened.send(()).unwrap();
                        pending.recv_timeout(Duration::from_secs(10)).unwrap();
                    })
                });
                opening.recv_timeout(Duration::from_secs(5)).unwrap();
                note_encoder_opened(
                    Publisher::new(&shared, generation),
                    "hevc_nvenc",
                    60,
                    &gpu,
                    None,
                );
                let expected_status = match stop {
                    Some(SupervisorCommand::Stop) => StreamStatus::Stopped,
                    Some(_) => StreamStatus::Starting,
                    None => StreamStatus::Recovering,
                };
                let effect = match &stop {
                    Some(command) => machine.on_command(command),
                    None => machine.on_stage_exit(
                        generation,
                        Stage::Capture,
                        &failed("capture crashed"),
                        Instant::now(),
                    ),
                };
                let session = shared.session.lock();
                let effect_shared = &shared;
                let supervisor = scope.spawn(move || {
                    finish_pipeline_effect(
                        &effect,
                        &machine.state,
                        effect_shared,
                        stats,
                        &mut None,
                        generation,
                    );
                });

                // The supervisor cannot change the session yet. The encoder
                // completes while the old transport still sees running.
                let deadline = Instant::now() + Duration::from_secs(5);
                while stats.lock().pipeline_running && Instant::now() < deadline {
                    std::thread::yield_now();
                }
                assert!(
                    !stats.lock().pipeline_running,
                    "{stop:?} still allows publication"
                );
                assert_eq!(stats.lock().stream_status, Some(expected_status));
                assert!(shared.running.load(Ordering::SeqCst));
                release.send(()).unwrap();
                while !worker.is_finished() && Instant::now() < deadline {
                    std::thread::yield_now();
                }
                assert!(worker.is_finished(), "the late fallback did not finish");

                // HELLO_ACK and heartbeat config take the locks in this order.
                let config = test_stream_config(&shared);
                assert_eq!(config.codec, CODEC_HEVC, "{stop:?}");
                assert_eq!(config.flags & STREAM_FLAG_SOFTWARE_ENCODER, 0, "{stop:?}");
                assert_eq!(*shared.wake_adapter.lock(), Some(1), "{stop:?}");
                {
                    let stats = stats.lock();
                    assert_eq!(stats.codec_name, "HEVC (NVENC)", "{stop:?}");
                    assert!(!stats.using_software_fallback, "{stop:?}");
                    assert!(stats.active_encoder.is_empty(), "{stop:?}");
                }
                drop(session);
                assert!(!worker.join().unwrap(), "{stop:?} queued fallback video");
                supervisor.join().unwrap();
                assert!(!shared.running.load(Ordering::SeqCst));
            });
        }
        let mut stats = stats.lock();
        stats.pipeline_running = previous.pipeline_running;
        stats.stream_status = previous.stream_status;
        stats.stream_start_attempt = previous.stream_start_attempt;
        stats.start_time = previous.start_time;
        stats.codec_name = previous.codec_name;
        stats.active_encoder = previous.active_encoder;
        stats.encoder_override = previous.encoder_override;
        stats.using_software_fallback = previous.using_software_fallback;
        stats.gpu_detection_stalled = previous.gpu_detection_stalled;
        stats.nvidia_driver_outdated = previous.nvidia_driver_outdated;
        stats.nvidia_driver_notice = previous.nvidia_driver_notice;
        stats.driver_update_vendors = previous.driver_update_vendors;
    }

    #[test]
    fn audio_failures_never_restart_or_exhaust_the_video_failure_budget() {
        let mut machine = Machine::new(7);
        for _ in 0..20 {
            assert_eq!(
                machine.on_stage_exit(
                    7,
                    Stage::Audio,
                    &StageOutcome::Failed("endpoint removed".into()),
                    Instant::now()
                ),
                Effect::None
            );
        }
        assert_eq!(machine.state, SupervisorState::Running { generation: 7 });
        assert_eq!(
            machine.on_stage_exit(
                7,
                Stage::Encoder,
                &StageOutcome::Failed("encoder failed".into()),
                Instant::now()
            ),
            Effect::StopPipeline
        );
        assert!(matches!(
            machine.state,
            SupervisorState::BackingOff { attempt: 1, .. }
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stream_runtime_prioritizes_the_transport_and_io_workers() {
        fn qos() -> u32 {
            unsafe extern "C" {
                fn pthread_get_qos_class_np(
                    thread: libc::pthread_t,
                    class: *mut u32,
                    priority: *mut i32,
                ) -> i32;
            }
            let mut class = 0;
            let mut priority = 0;
            assert_eq!(
                unsafe {
                    pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut priority)
                },
                0
            );
            class
        }

        // Keep the test runner's own QoS unchanged. New Rust threads start at
        // default QoS on macOS, even with an interactive-priority parent.
        std::thread::spawn(|| {
            let runtime = stream_runtime().unwrap();
            let transport_qos = qos();
            let worker_qos =
                runtime.block_on(async { tokio::spawn(async { qos() }).await.unwrap() });
            assert_eq!(
                transport_qos, 0x21,
                "transport must match capture and encode"
            );
            assert_eq!(worker_qos, 0x21, "I/O workers must promptly wake transport");
        })
        .join()
        .unwrap();
    }

    /// Stop and giving up wait for a manual Start: their session ends with
    /// a goodbye. A stream that restarts by itself keeps its session.
    #[test]
    fn only_a_stop_that_waits_for_start_ends_the_session() {
        use crate::transport::link::PeerId;
        use crate::transport::session::ConfigSource;
        use eternal_wire::v2::control::{
            parse_control, ByeReason, ControlMessage, Hello2, StreamConfig, CAP_DECODE_H264,
        };
        struct Config;
        impl ConfigSource for Config {
            fn stream_config(&self) -> StreamConfig {
                StreamConfig {
                    stream_epoch: 1,
                    width: 1280,
                    height: 720,
                    fps: 60,
                    codec: 0,
                    flags: 0,
                    bitrate_bps: 10_000_000,
                }
            }
            fn host_name(&self) -> String {
                "TEST-HOST".into()
            }
        }
        // Stops the pipeline as the run loop does, with an iPad streaming,
        // and returns the goodbye left for the transport to send.
        let stop = |state: &SupervisorState| {
            let shared = SharedControl::new(19899, 10_000_000);
            shared.pairing.lock().required = false;
            shared.running.store(true, Ordering::SeqCst);
            let peer = PeerId::udp("127.0.0.1:19898".parse().unwrap());
            let hello = ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: 1,
                listen_port: 19898,
                decoder_caps: CAP_DECODE_H264,
                feature_caps: 0,
                screen_px_w: 1280,
                screen_px_h: 720,
                screen_pt_w: 1280,
                screen_pt_h: 720,
                refresh_hz: 60,
                device_name: "stop test".into(),
                device_id: 0,
                preferred_fps: 0,
                auth_token: [0; 16],
                pairing_code: 0,
            });
            shared
                .session
                .lock()
                .handle_control(peer, 0, hello, &Config, Instant::now());
            finish_pipeline_effect(
                &Effect::StopPipeline,
                state,
                &shared,
                &parking_lot::Mutex::new(PipelineStats::default()),
                &mut None,
                1,
            );
            assert!(!shared.running.load(Ordering::SeqCst));
            let goodbye = shared.session.lock().take_goodbye();
            let ended = !shared.client_connected();
            goodbye.map(|goodbye| {
                assert_eq!(goodbye.peer, peer);
                assert!(ended, "a goodbye ends the session");
                match parse_control(&goodbye.bye) {
                    Ok((_, ControlMessage::Bye(reason))) => reason,
                    other => panic!("not a goodbye: {other:?}"),
                }
            })
        };

        let mut machine = Machine::new(1);
        assert_eq!(
            machine.on_command(&SupervisorCommand::Stop),
            Effect::StopPipeline
        );
        assert_eq!(stop(&machine.state), Some(ByeReason::UserDisconnect));

        let mut machine = Machine::new(1);
        let t0 = Instant::now();
        let mut effect = Effect::None;
        for _ in 0..=STORM_LIMIT {
            effect = machine.on_stage_exit(1, Stage::Encoder, &failed("x"), t0);
            if let SupervisorState::BackingOff { .. } = machine.state {
                assert_eq!(stop(&machine.state), None, "a backoff keeps the session");
                machine.note_started(1);
            }
        }
        assert_eq!(effect, Effect::StopPipeline);
        assert!(matches!(
            machine.state,
            SupervisorState::Failed {
                stage: Stage::Encoder,
                ..
            }
        ));
        assert_eq!(
            stop_when_stopped(&machine.state),
            Some(StreamStop::GaveUp(StageFailure::Encoder))
        );
        assert_eq!(stop(&machine.state), Some(ByeReason::Error));

        let mut machine = Machine::new(1);
        machine.wait_for_port(t0);
        assert_eq!(stop(&machine.state), None, "a held port keeps the session");
    }

    fn failed(reason: &str) -> StageOutcome {
        StageOutcome::Failed(reason.to_string())
    }

    #[test]
    fn stage_failure_backs_off_then_restarts() {
        let mut machine = Machine::new(1);
        let t0 = Instant::now();

        let effect = machine.on_stage_exit(1, Stage::Capture, &failed("dxgi died"), t0);
        assert_eq!(effect, Effect::StopPipeline);
        assert!(matches!(machine.state, SupervisorState::BackingOff { .. }));

        // Before the backoff elapses: no start.
        assert_eq!(
            machine.on_tick(t0 + Duration::from_millis(100)),
            Effect::None
        );
        // After: start.
        assert_eq!(
            machine.on_tick(t0 + Duration::from_millis(600)),
            Effect::Start
        );
        machine.note_started(2);
        assert!(matches!(
            machine.state,
            SupervisorState::Running { generation: 2 }
        ));
    }

    #[test]
    fn stop_wins_over_a_stale_tray_or_header_restart() {
        let stats = parking_lot::Mutex::new(PipelineStats::new());
        let mut machine = Machine::new(1);
        let shared = SharedControl::new(0, 8_000_000);
        let click = |restart| SupervisorCommand::StartFromHeader {
            restart,
            attempt: stats.lock().stream_start_attempt,
        };
        let stale = click(true);
        let effect = machine.on_queued_command(SupervisorCommand::Stop, &stats, || ());
        assert_eq!(effect, Effect::StopPipeline);
        finish_pipeline_effect(&effect, &machine.state, &shared, &stats, &mut None, 1);
        // The stream that runs, or the next one, keeps what it knows.
        let forget = || panic!("a dropped click forgot the failed encoders");
        assert_eq!(
            machine.on_queued_command(stale, &stats, forget),
            Effect::None
        );
        assert_eq!(machine.state, SupervisorState::Stopped);
        assert_eq!(
            machine.on_queued_command(click(false), &stats, forget),
            Effect::Start
        );
        let mut forgot = false;
        let accepted = machine.on_queued_command(click(true), &stats, || forgot = true);
        assert_eq!(accepted, Effect::Restart);
        assert!(forgot, "Restart tries the failed encoders again");
    }

    #[test]
    fn a_restart_queued_at_backoff_expiry_resets_the_budget_without_starting_again() {
        let shared = SharedControl::new(0, 8_000_000);
        let stats = parking_lot::Mutex::new(PipelineStats::new());
        let mut machine = Machine::new(1);
        let failure = failed("encoder failed");
        let mut now = Instant::now();

        for generation in 1..=STORM_LIMIT as u64 {
            machine.note_started(generation);
            machine.on_stage_exit(generation, Stage::Encoder, &failure, now);
            let SupervisorState::BackingOff { until, .. } = machine.state else {
                panic!("expected backoff after failure {generation}");
            };
            now = until;
        }

        let restart = SupervisorCommand::StartFromHeader {
            restart: true,
            attempt: stats.lock().stream_start_attempt,
        };
        let effect = machine.on_tick(now);
        assert_eq!(effect, Effect::Start);
        let generation = STORM_LIMIT as u64;
        finish_pipeline_effect(
            &effect,
            &machine.state,
            &shared,
            &stats,
            &mut None,
            generation,
        );
        machine.note_started(generation + 1);
        assert_eq!(
            machine.on_queued_command(restart, &stats, || ()),
            Effect::None
        );

        machine.on_stage_exit(generation + 1, Stage::Encoder, &failure, now);
        assert_eq!(
            machine.state,
            SupervisorState::BackingOff {
                until: now + backoff_base(),
                attempt: 1,
            }
        );
    }

    #[test]
    fn stale_generation_reports_are_ignored() {
        let mut machine = Machine::new(5);
        let effect = machine.on_stage_exit(3, Stage::Encoder, &failed("zombie"), Instant::now());
        assert_eq!(effect, Effect::None);
        assert!(matches!(machine.state, SupervisorState::Running { .. }));
    }

    /// A stream asks to start again on its own only while it runs: after
    /// Stop, the storm brake or a newer stream, nothing starts.
    #[test]
    fn a_stream_restarts_itself_only_while_it_runs() {
        let restart = |generation| SupervisorCommand::RestartStream { generation };
        let mut machine = Machine::new(5);
        assert_eq!(machine.on_command(&restart(4)), Effect::None);
        assert_eq!(machine.on_command(&restart(5)), Effect::Restart);
        machine.note_started(6);

        assert_eq!(
            machine.on_command(&SupervisorCommand::Stop),
            Effect::StopPipeline
        );
        assert_eq!(machine.on_command(&restart(6)), Effect::None);
        assert_eq!(machine.state, SupervisorState::Stopped);

        machine.state = SupervisorState::Failed {
            reason: "encoder".into(),
            stage: Stage::Encoder,
        };
        assert_eq!(machine.on_command(&restart(6)), Effect::None);
        let t0 = Instant::now();
        machine.note_started(7);
        machine.on_stage_exit(7, Stage::Capture, &failed("dxgi died"), t0);
        assert_eq!(machine.on_command(&restart(7)), Effect::None);
        assert!(matches!(machine.state, SupervisorState::BackingOff { .. }));
    }

    /// A setting that applies at once (the second screen's orientation)
    /// restarts a stream that is on, also while it backs off or waits for
    /// the port, but never undoes Stop or starts a stream that failed.
    #[test]
    fn a_changed_setting_restarts_only_a_stream_that_is_on() {
        let restart = SupervisorCommand::RestartIfOn;
        let mut machine = Machine::new(5);
        assert_eq!(machine.on_command(&restart), Effect::Restart);
        machine.note_started(6);
        let t0 = Instant::now();
        machine.on_stage_exit(6, Stage::Capture, &failed("dxgi died"), t0);
        assert!(matches!(machine.state, SupervisorState::BackingOff { .. }));
        assert_eq!(machine.on_command(&restart), Effect::Restart);
        machine.note_started(7);
        machine.state = SupervisorState::WaitingForPort { next_check: t0 };
        assert_eq!(machine.on_command(&restart), Effect::Restart);
        machine.note_started(8);

        assert_eq!(
            machine.on_command(&SupervisorCommand::Stop),
            Effect::StopPipeline
        );
        assert_eq!(machine.on_command(&restart), Effect::None);
        assert_eq!(machine.state, SupervisorState::Stopped);

        let failed_state = SupervisorState::Failed {
            reason: "encoder".into(),
            stage: Stage::Encoder,
        };
        machine.state = failed_state.clone();
        assert_eq!(machine.on_command(&restart), Effect::None);
        assert_eq!(machine.state, failed_state);

        machine.state = SupervisorState::ShutDown;
        assert_eq!(machine.on_command(&restart), Effect::None);
    }

    #[test]
    fn restart_storm_lands_in_failed_until_manual_start() {
        let mut machine = Machine::new(1);
        let t0 = Instant::now();
        let mut generation = 1;
        for i in 0..STORM_LIMIT {
            let at = t0 + Duration::from_secs(i as u64 * 5);
            let effect = machine.on_stage_exit(generation, Stage::Encoder, &failed("boom"), at);
            assert_eq!(effect, Effect::StopPipeline, "failure {i}");
            generation += 1;
            machine.note_started(generation);
        }
        // The storm-limit-th+1 failure inside the window trips the brake.
        let effect = machine.on_stage_exit(
            generation,
            Stage::Encoder,
            &failed("boom"),
            t0 + Duration::from_secs(30),
        );
        assert_eq!(effect, Effect::StopPipeline);
        assert!(matches!(machine.state, SupervisorState::Failed { .. }));

        // Ticks do nothing in Failed; a manual Start recovers.
        assert_eq!(machine.on_tick(t0 + Duration::from_secs(600)), Effect::None);
        assert_eq!(machine.on_command(&SupervisorCommand::Start), Effect::Start);
    }

    #[test]
    fn stop_then_start_cycle() {
        let mut machine = Machine::new(1);
        assert_eq!(
            machine.on_command(&SupervisorCommand::Stop),
            Effect::StopPipeline
        );
        assert!(matches!(machine.state, SupervisorState::Stopped));
        // Failures while stopped are ignored (they're the pipeline winding down).
        assert_eq!(
            machine.on_stage_exit(1, Stage::Capture, &failed("late"), Instant::now()),
            Effect::None
        );
        assert_eq!(machine.on_command(&SupervisorCommand::Start), Effect::Start);
    }

    /// The PC sleeps for two hours mid-stream. Windows' clock counts the time
    /// asleep, so at the supervisor's first look after waking, before capture
    /// has run again, every heartbeat looks two hours old. The field logged
    /// "capture loop silent for 184184ms" up to 12886316ms this way.
    #[test]
    fn a_pc_that_slept_is_not_a_wedged_pipeline() {
        let shared = SharedControl::new(0, 1);
        let mut machine = Machine::new(1);
        let beat = |now_ms: u64| {
            shared.hb_capture_loop_ms.store(now_ms, Ordering::Relaxed);
            shared.hb_capture_frame_ms.store(now_ms, Ordering::Relaxed);
            shared.hb_encode_frame_ms.store(now_ms, Ordering::Relaxed);
        };
        let mut now_ms = 10_000;
        beat(now_ms);
        for _ in 0..8 {
            now_ms += 250;
            beat(now_ms);
            assert_eq!(wedge_reason_at(&shared, &mut machine, now_ms), None);
        }
        // Asleep: no thread runs, the clock moves on two hours.
        now_ms += 2 * 3600 * 1000;
        assert_eq!(wedge_reason_at(&shared, &mut machine, now_ms), None);
        // The displays wake slowly: capture is stuck in a driver call for
        // 6 s, then runs again. No restart.
        let woke = now_ms;
        while now_ms < woke + 6_000 {
            now_ms += 250;
            assert_eq!(wedge_reason_at(&shared, &mut machine, now_ms), None);
        }
        while now_ms < woke + 12_000 {
            now_ms += 250;
            beat(now_ms);
            assert_eq!(wedge_reason_at(&shared, &mut machine, now_ms), None);
        }

        // A real wedge once awake is caught as before: 3 s after the capture
        // loop stops.
        let stuck = now_ms;
        while now_ms < stuck + 3_000 {
            now_ms += 250;
            assert_eq!(wedge_reason_at(&shared, &mut machine, now_ms), None);
        }
        now_ms += 250;
        assert_eq!(
            wedge_reason_at(&shared, &mut machine, now_ms),
            Some("capture loop silent for 3250ms".into())
        );

        // A capture loop that never runs again after waking is restarted
        // when the grace ends.
        let mut machine = Machine::new(2);
        beat(now_ms);
        assert_eq!(wedge_reason_at(&shared, &mut machine, now_ms), None);
        now_ms += 250;
        assert_eq!(wedge_reason_at(&shared, &mut machine, now_ms), None);
        now_ms += 3600 * 1000;
        assert_eq!(wedge_reason_at(&shared, &mut machine, now_ms), None);
        let woke = now_ms;
        while now_ms < woke + WAKE_GRACE_MS - 250 {
            now_ms += 250;
            assert_eq!(wedge_reason_at(&shared, &mut machine, now_ms), None);
        }
        now_ms += 250;
        assert_eq!(
            wedge_reason_at(&shared, &mut machine, now_ms),
            Some("capture loop silent for 10000ms".into())
        );
    }

    /// A restart joins the old generation for up to 5 s between two looks;
    /// the new generation's watchdog starts from its own first look.
    #[test]
    fn a_restart_is_not_taken_for_a_sleep() {
        let shared = SharedControl::new(0, 1);
        let mut machine = Machine::new(1);
        let mut now_ms = 10_000;
        shared.hb_capture_loop_ms.store(now_ms, Ordering::Relaxed);
        assert_eq!(wedge_reason_at(&shared, &mut machine, now_ms), None);
        assert_eq!(
            machine.on_wedged("capture loop silent", Instant::now()),
            Effect::StopPipeline
        );
        now_ms += 100;
        assert_eq!(wedge_reason_at(&shared, &mut machine, now_ms), None);
        // The join took 5 s, then the new generation started.
        now_ms += 5_000;
        machine.note_started(2);
        shared
            .hb_capture_loop_ms
            .store(now_ms - 3_500, Ordering::Relaxed);
        assert!(wedge_reason_at(&shared, &mut machine, now_ms).is_some());
    }

    #[test]
    fn wedge_detection_restarts() {
        let mut machine = Machine::new(1);
        let effect = machine.on_wedged("no frames for 5s", Instant::now());
        assert_eq!(effect, Effect::StopPipeline);
        assert!(matches!(machine.state, SupervisorState::BackingOff { .. }));
    }

    #[test]
    fn an_automatic_port_check_keeps_the_stream_waiting() {
        let shared = SharedControl::new(0, 8_000_000);
        let now = Instant::now();
        let mut machine = Machine::new(1);
        machine.wait_for_port(now);
        let stats = parking_lot::Mutex::new(PipelineStats::new());
        stats.lock().stream_status = Some(StreamStatus::WaitingForPort);

        let effect = machine.on_tick(now);
        assert_eq!(effect, Effect::Start);
        finish_pipeline_effect(&effect, &machine.state, &shared, &stats, &mut None, 1);

        // The port check is next. The header still offers only Stop.
        let stats = stats.lock();
        assert_eq!(stats.stream_status, Some(StreamStatus::WaitingForPort));
        assert!(!stats.pipeline_running);
    }

    /// A port another program holds for an hour: checked every 2 s, never
    /// a failure, never parked in Failed, and started at the first check
    /// that finds it free.
    #[test]
    fn a_held_port_is_waited_for_without_a_storm() {
        use crate::startup::port::RECHECK;
        let mut machine = Machine::new(1);
        let t0 = Instant::now();
        assert_eq!(machine.wait_for_port(t0 + RECHECK), Effect::StopPipeline);
        let mut checks = 0;
        let mut now = t0;
        while now < t0 + Duration::from_secs(3600) {
            now += Duration::from_millis(250);
            if machine.on_tick(now) == Effect::Start {
                checks += 1;
                // Still held.
                machine.wait_for_port(now + RECHECK);
            }
        }
        assert!((1790..=1800).contains(&checks), "{checks} checks");
        assert!(matches!(
            machine.state,
            SupervisorState::WaitingForPort { .. }
        ));
        // Free at the next check: the stream starts.
        let next = now + RECHECK;
        assert_eq!(machine.on_tick(next), Effect::Start);
        machine.note_started(2);
        // The hour of waiting used none of the failure budget.
        for i in 0..STORM_LIMIT as u64 {
            let at = next + Duration::from_secs(i);
            machine.on_stage_exit(2 + i, Stage::Encoder, &failed("flap"), at);
            assert!(matches!(machine.state, SupervisorState::BackingOff { .. }));
            machine.note_started(3 + i);
        }
    }

    /// The port was free at the check, then another program took it before
    /// the stream's bind: the transport's exit waits for the port and checks
    /// again at once, however often it happens.
    #[test]
    fn a_port_taken_before_the_bind_is_checked_again_at_once() {
        let mut machine = Machine::new(1);
        let t0 = Instant::now();
        for generation in 1..=STORM_LIMIT as u64 * 3 {
            let at = t0 + Duration::from_millis(generation * 10);
            assert_eq!(
                machine.on_stage_exit(generation, Stage::Transport, &StageOutcome::PortInUse, at),
                Effect::StopPipeline
            );
            assert_eq!(machine.on_tick(at), Effect::Start);
            machine.note_started(generation + 1);
        }
        assert!(matches!(machine.state, SupervisorState::Running { .. }));
    }

    /// Stop while waiting leaves the stream off when the port frees up;
    /// Start retries at once.
    #[test]
    fn stop_while_waiting_for_the_port_stays_stopped() {
        let mut machine = Machine::new(1);
        let t0 = Instant::now();
        machine.wait_for_port(t0);
        assert_eq!(
            machine.on_command(&SupervisorCommand::Stop),
            Effect::StopPipeline
        );
        assert_eq!(machine.state, SupervisorState::Stopped);
        assert_eq!(machine.on_tick(t0 + Duration::from_secs(10)), Effect::None);

        machine.wait_for_port(t0 + Duration::from_secs(60));
        assert_eq!(machine.on_command(&SupervisorCommand::Start), Effect::Start);
    }

    /// Stop Sharing in macOS' own menu is a wish: nothing starts the stream
    /// again but Start, and it doesn't count as a failure.
    #[test]
    fn a_stream_the_user_stopped_in_macos_stays_stopped() {
        let mut machine = Machine::new(1);
        let t0 = Instant::now();
        for generation in 1..=STORM_LIMIT as u64 + 1 {
            assert_eq!(
                machine.on_stage_exit(generation, Stage::Capture, &StageOutcome::StoppedByUser, t0),
                Effect::StopPipeline
            );
            assert_eq!(machine.state, SupervisorState::Stopped);
            assert_eq!(machine.on_tick(t0 + Duration::from_secs(60)), Effect::None);
            assert_eq!(
                machine.on_command(&SupervisorCommand::RestartIfOn),
                Effect::None
            );
            assert_eq!(machine.on_command(&SupervisorCommand::Start), Effect::Start);
            machine.note_started(generation + 1);
        }
    }

    /// An encoder that is silent for the first `stuck` seconds, with a
    /// watchdog that notices after 3.25 s: when each try began.
    fn tries_with_a_stuck_encoder(machine: &mut Machine, stuck: f64, until: f64) -> Vec<f64> {
        let t0 = Instant::now();
        let (mut at, mut generation, mut tries) = (0.0, 1, Vec::new());
        while at < until && at < stuck {
            at += 3.25;
            machine.on_wedged("encoder silent", t0 + Duration::from_secs_f64(at));
            let SupervisorState::BackingOff { until, .. } = machine.state else {
                break;
            };
            assert_eq!(
                machine.on_tick(until - Duration::from_millis(1)),
                Effect::None
            );
            assert_eq!(machine.on_tick(until), Effect::Start);
            at = (until - t0).as_secs_f64();
            tries.push(at);
            generation += 1;
            machine.note_started(generation);
        }
        tries
    }

    /// A Mac's encoder can be stuck for longer than the storm brake waits.
    #[test]
    fn a_mac_with_a_device_connected_tries_again_every_minute() {
        let mut machine = Machine::new(1);
        machine.a_device_waits();
        let tries = tries_with_a_stuck_encoder(&mut machine, 600.0, 600.0);
        let pauses: Vec<_> = tries.windows(2).map(|w| (w[1] - w[0]).round()).collect();
        let (quick, slow) = pauses.split_at(STORM_LIMIT - 1);
        assert!(quick.iter().all(|pause| *pause < 35.0), "{pauses:?}");
        assert!(
            slow.len() > 6 && slow.iter().all(|p| *p == 63.0),
            "{pauses:?}"
        );

        // The next failure is as slow, until it ran well for a minute.
        machine.on_wedged("encoder silent", Instant::now());
        assert!(machine.waits_a_minute());
        machine.note_started(90);
        assert!(!machine.waits_a_minute(), "it is trying");
        machine.note_healthy();
        machine.on_wedged("encoder silent", Instant::now());
        assert!(!machine.waits_a_minute());

        // Try again in the window starts over, and Stop ends it.
        let mut machine = Machine::new(1);
        machine.a_device_waits();
        tries_with_a_stuck_encoder(&mut machine, 200.0, 200.0);
        machine.on_wedged("encoder silent", Instant::now());
        assert!(machine.waits_a_minute());
        assert_eq!(
            machine.on_command(&SupervisorCommand::Restart),
            Effect::Restart
        );
        machine.note_started(91);
        machine.on_wedged("encoder silent", Instant::now());
        assert!(!machine.waits_a_minute());
        machine.on_command(&SupervisorCommand::Stop);
        assert_eq!(machine.state, SupervisorState::Stopped);
    }

    /// A PC, and a Mac nobody is connected to, give up as before.
    #[test]
    fn without_a_waiting_device_the_storm_brake_gives_up() {
        let mut machine = Machine::new(1);
        let tries = tries_with_a_stuck_encoder(&mut machine, 600.0, 600.0);
        assert_eq!(tries.len(), STORM_LIMIT);
        assert!(matches!(machine.state, SupervisorState::Failed { .. }));
        assert!(!machine.waits_a_minute());
    }

    #[test]
    fn healthy_stretch_resets_the_budget() {
        let mut machine = Machine::new(1);
        let t0 = Instant::now();
        let mut generation = 1;
        for i in 0..STORM_LIMIT - 1 {
            machine.on_stage_exit(
                generation,
                Stage::Encoder,
                &failed("flap"),
                t0 + Duration::from_secs(i as u64),
            );
            generation += 1;
            machine.note_started(generation);
        }
        machine.note_healthy();
        // Old restarts still in the window count toward the storm, but the
        // budget reset keeps backoff small; verify we can still restart
        // rather than land in Failed after a healthy stretch + one failure
        // outside the window.
        let effect = machine.on_stage_exit(
            generation,
            Stage::Encoder,
            &failed("one more"),
            t0 + STORM_WINDOW + Duration::from_secs(1),
        );
        assert_eq!(effect, Effect::StopPipeline);
        assert!(matches!(machine.state, SupervisorState::BackingOff { .. }));
    }
}
