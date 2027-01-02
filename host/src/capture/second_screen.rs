//! Starting the second screen beside a live mirror.
//!
//! 0.3.2 held video back while it turned the virtual display on: about 3 s
//! for the Enable task (6 s behind a Disable still running), then up to 10 s
//! for the display to attach. The iPad gives up 10 s after the handshake when
//! no frame has decoded, so on a PC whose display attached slowly or never,
//! the iPad left first and the mirror fallback never reached it. Over USB the
//! host dialed again a second later and turned the display off and on again
//! for every attempt.
//!
//! Now a connecting iPad gets the mirror at once, from the capture generation
//! already running, so the display has up to 30 s to attach. One worker
//! thread here turns the display on and off, fed
//! by a queue, so capture never waits for the driver, and the gap between
//! changes, a start cancelled by a mode change and quitting are decided in
//! one place. Once the display attaches the transport restarts the pipeline
//! onto it, and the second screen must deliver a real image within
//! [`PROVE_TIMEOUT`] of that switch, across any restarts meanwhile;
//! otherwise the stream goes back to the mirror. A start that failed is
//! remembered, across app runs too ([`memory`]): later connections stay on
//! the mirror until the wait after it ends, the user clicks Try again,
//! restarts the stream, or changes the mode. Not while the mirror itself is
//! blocked ([`mirror_blocked_now`]): then the mirror shows nothing, so a
//! failure is not saved and the next connection tries the second screen
//! again, no sooner than [`BLOCKED_EXTEND_RETRY`] after Windows kept the
//! desktop off it.

pub(crate) mod facts;
#[cfg(any(test, debug_assertions))]
pub mod fake;
mod memory;
pub(crate) mod scale;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
#[cfg(any(windows, test, debug_assertions))]
use tracing::info;
use tracing::warn;

use crate::arrangement::Placement;
#[cfg(test)]
use crate::arrangement::Side;
#[cfg(any(windows, test, debug_assertions))]
use crate::arrangement::{NotMoved, Screen};
#[cfg(any(windows, test, debug_assertions))]
use crate::control::CaptureTarget;
use crate::control::{Presence, SharedControl, VddStatus};
#[cfg(any(windows, test, debug_assertions))]
use crate::display_scale::Scales;
use crate::gpu_preference::AdapterId;
#[cfg(any(windows, test, debug_assertions))]
use crate::refresh_rates::Monitor;
#[cfg(any(windows, test, debug_assertions))]
use crate::supervisor::Publisher;
use crate::vdd::TaskFailure;
pub(crate) use memory::PANEL_LOST;

/// The home page's reason for a lost panel from before the last restart:
/// the panel is back, and Second screen only waits to be chosen again.
pub(crate) const PANEL_LOST_BEFORE: &str = "panel_lost_before";
use memory::{Hold, Memory};

#[cfg(any(windows, test, debug_assertions))]
use super::{wait_for_virtual_output, AttachResult, OutputInfo, Reuse};
#[cfg(any(windows, test, debug_assertions))]
use crate::vdd::EnableReport;
#[cfg(any(windows, test, debug_assertions))]
use crate::vdd_device::{DeviceState, VddProblem};
#[cfg(any(windows, test, debug_assertions))]
use crate::vdd_settings::VddMode;

/// How long the second screen stays on after its iPad leaves. A USB redial
/// comes about 1 s after the tunnel closes, and an iPad returning from the
/// background or a short Wi-Fi drop is back within seconds; both find the
/// second screen still there.
pub(crate) const RELEASE_GRACE: Duration = Duration::from_secs(10);

/// The host never turns the virtual display on or off again sooner than this
/// after its previous change. Each change adds or removes a display adapter:
/// the PC's screens blink and Windows plays its device sound.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) const MIN_TOGGLE_GAP: Duration = Duration::from_secs(10);

/// How long the second screen has, from the switch onto it, to capture a
/// real image. Until then the iPad keeps showing the last mirror frame; a
/// display that fails to duplicate, or only ever times out, goes back to the
/// mirror after this.
pub const PROVE_TIMEOUT: Duration = Duration::from_secs(5);

/// What proves the second screen. True: an image read back for the encoder
/// from a frame Windows presented (`LastPresentTime != 0`). False: any frame
/// the duplication delivers, even one that only moves the pointer.
#[cfg(windows)]
pub(crate) const PROOF_NEEDS_IMAGE: bool = true;

#[cfg(any(windows, test, debug_assertions))]
const WAIT_STEP: Duration = Duration::from_millis(100);

/// How long a stopped pipeline may take to come back before the display is
/// left off: a restart joins the old generation for up to 5 s, while a quit
/// or Stop leaves it stopped.
#[cfg(any(windows, test, debug_assertions))]
const STOPPED_WAIT: Duration = Duration::from_secs(6);

/// How long the attempt after "kept your desktop off it" waits, while the
/// user picks Extend with Windows key + P or in Settings. The iPad has the
/// mirror meanwhile, so it stays connected. The usual wait is as long, so
/// this only matters when `ETERNAL_VDD_TIMEOUT_SECS` sets a shorter one; the
/// two are never added.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) const EXTEND_TIMEOUT: Duration = Duration::from_secs(30);

/// While the mirror is blocked, how long after a start Windows kept the
/// desktop off (it showed the second screen as a copy) the next one waits.
/// Every connection would otherwise turn the display on and off again
/// while Windows' choice stays the same; the notices say to choose Extend
/// or switch graphics cards, and Try again starts at once.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) const BLOCKED_EXTEND_RETRY: Duration = Duration::from_secs(120);

/// How long the device may run with no monitor, while the attach waits,
/// before the attempt ends. Where the second screen works, the monitor is
/// there by the time the Enable task returns; where it never came, waiting
/// out the whole attach timeout only delayed the fallback.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) const NO_MONITOR_WAIT: Duration = Duration::from_secs(10);

/// How often the attach wait reads the device's state.
#[cfg(any(windows, test, debug_assertions))]
const DEVICE_READ_EVERY: Duration = Duration::from_secs(1);

/// Why Second screen mirrors on this PC without trying: Windows 10 with no
/// display driver ([`Windows`]). Not saved: each app run reads Windows
/// again.
pub(crate) const WINDOWS_10: &str = "windows_10";

/// Why Second screen mirrors on a Windows 10 PC with the display driver: a
/// start failed there. It is tried again as any failed start is: after the
/// wait for a saved failure, at Try again, or when Second screen is chosen
/// again.
pub(crate) const WINDOWS_10_FAILED: &str = "windows_10_failed";

/// The first Windows 11 build. The display driver Setup installs is built
/// for Windows 11's display driver framework: on Windows 10 Windows adds its
/// screen on some PCs and not on others, and on some only at times.
#[cfg(any(windows, test))]
const FIRST_WINDOWS_11_BUILD: u32 = 22000;

/// Set to `1` to try Second screen on Windows 10 anyway, for testing.
pub const WINDOWS_10_OVERRIDE: &str = "ETERNAL_SECOND_SCREEN_ON_WINDOWS_10";

/// How long the iPad says that Second screen needs Windows 11, from the
/// connection that mirrors for it. The mirror works, so the notice doesn't
/// stay over it.
pub(crate) const WINDOWS_10_IPAD_NOTICE: Duration = Duration::from_secs(10);

/// Whether the bundled display driver can show a second screen on Windows
/// `build`, or a tester asked to try anyway (`forced`). An unknown build is
/// tried, as before. A driver that works on Windows 10 lifts the limit here.
#[cfg(any(windows, test))]
pub(crate) fn driver_supports_windows(build: Option<u32>, forced: bool) -> bool {
    forced || build.is_none_or(|build| build >= FIRST_WINDOWS_11_BUILD)
}

/// Second screen on this Windows, as [`note_windows`] read it at startup.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Windows {
    /// Windows 11, an unknown build, or the tester's override.
    #[default]
    Supported,
    /// Windows 10 with the display driver: tried, as on Windows 11.
    Tried,
    /// Windows 10 without the display driver: Second screen mirrors.
    #[cfg_attr(not(any(windows, test)), allow(dead_code))] // Read from Windows only.
    NoDriver,
    /// Windows 10 with the display driver, and the last start failed, for
    /// this reason, with no more specific cause ([`no_specific_cause`]):
    /// Second screen mirrors until it is tried again.
    // Set by the worker only.
    #[cfg_attr(not(any(windows, test, debug_assertions)), allow(dead_code))]
    Failed(&'static str),
}

impl Windows {
    /// Second screen mirrors without turning the driver on.
    fn held(self) -> bool {
        matches!(self, Self::NoDriver | Self::Failed(_))
    }

    /// A held connection's fallback in the session summary: no driver, or
    /// the failure remembered, as 0.3.4 named a remembered failure.
    fn summary(self) -> &'static str {
        match self {
            Self::Failed(_) => "remembered",
            _ => "no_driver",
        }
    }
}

/// Whether a failed start on Windows 10 has no more specific cause than
/// Windows 10 itself: the driver tasks work, and the device ran with no
/// screen or couldn't say. Any other problem keeps its own notice and
/// handling, as on Windows 11 (Extend, a reinstall, a restart).
pub(crate) fn no_specific_cause(
    problem: Option<crate::vdd_device::VddProblem>,
    health: crate::vdd::VddTaskHealth,
) -> bool {
    health == crate::vdd::VddTaskHealth::Ok
        && matches!(
            problem,
            None | Some(crate::vdd_device::VddProblem::NoDisplay)
        )
}

/// How long quitting waits for the worker to exit after the last Enable.
const QUIT_JOIN: Duration = Duration::from_secs(5);

/// How long quitting waits for an Enable in flight: the driver task's own
/// limit is 30 s.
const QUIT_ENABLE_WAIT: Duration = Duration::from_secs(35);

/// How long quitting waits for the second screen record to be written,
/// once the window is gone. A spinning disk shared with a build stalled for
/// more than 30 s at times.
const QUIT_SAVE_WAIT: Duration = Duration::from_secs(30);

/// What the transport does next for the second screen.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Nothing,
    /// A viewer arrived: start the display beside the mirror.
    Attach,
    /// The display attached while the mirror streamed: restart onto it.
    Switch,
    /// Nobody came back within the grace period: restart to turn it off.
    Release,
    /// The display showed no picture: restart onto the mirror, turn it off.
    Fallback(&'static str),
    /// A connection or a capture restart met the display kept from before,
    /// and the reuse rules ([`super::reuse_vdd`]) would change it: the
    /// worker applies them.
    CheckKept,
}

/// The second screen being streamed, before its first image. It outlives the
/// capture generation that started it: a restart meanwhile keeps the
/// deadline and any capture failure.
#[derive(Debug, Clone, Copy)]
struct Proving {
    generation: u64,
    since: Instant,
    capture_failed: bool,
    /// Windows lost or blocked the desktop (a secure screen, a display
    /// change, a GPU reset), and capture hasn't got it back: a failure now is
    /// not the PC's.
    interrupted: bool,
    /// How often Windows lost the desktop during this proof while it was
    /// the user's, with the displays on.
    losses: u32,
    /// The last try to get the display back failed with an error that does
    /// not pass, such as DXGI_ERROR_UNSUPPORTED.
    persistent: bool,
    /// A time-limited driver call of this generation is outstanding (see
    /// [`driver_call`]): a failure now may be the driver's, not the PC's.
    call_pending: bool,
    /// Windows lost the desktop during this proof while it was away (a
    /// secure screen, the displays off), even if it is back by the failure.
    away_seen: bool,
}

/// A second screen that loses the user's desktop more often than this in one
/// proof goes back to the mirror at once, for this app run only, so a display
/// that keeps dropping out can't hold the iPad on the last mirror frame:
/// losses that pass, however many, are never the PC's failure. Losses behind
/// a secure screen or with the displays off don't count.
const LOSS_LIMIT: u32 = 8;

/// The output a second screen proves itself on: its adapter's LUID and its
/// device name. A display back under the same name on another adapter is
/// another display.
pub(crate) type ProofOutput = (crate::gpu_preference::AdapterId, String);

/// How often [`State::retry_if_back`] asks Windows whether the desktop is
/// back.
const DESKTOP_CHECK: Duration = Duration::from_secs(1);

/// How long after a second screen fails, having lost the desktop, Windows
/// may still say a secure screen took it or the displays went off, and be
/// taken as the cause. Windows can say so many seconds after the loss.
const LATE_AWAY_WINDOW: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
pub(crate) struct State {
    /// We corrected the primary for this attachment only. Saving a later
    /// automatic move or resize would also persist the temporary layout.
    #[cfg(any(windows, test, debug_assertions))]
    pub(super) temporary_primary: bool,
    /// The display attached; the stream has not moved onto it yet.
    switch_pending: bool,
    /// When the attached display was last seen without a viewer.
    viewer_left_at: Option<Instant>,
    /// An Enable can still finish after we stop looking for its output.
    pending_enable: bool,
    /// The grace period ended; the next capture generation turns it off.
    release_requested: bool,
    /// When the host last turned the display on or off.
    last_toggle: Option<Instant>,
    /// A start is claimed: its Attach is queued or running.
    attaching: bool,
    /// A connection, or a capture restart, met the display kept from an
    /// earlier one: the next step checks it against the reuse rules.
    kept_met: bool,
    /// A size was picked in the app since the display was last settled:
    /// the next start settles it again (see [`settle_again`]).
    settle_asked: bool,
    /// The worker carries out a command.
    working: bool,
    /// Windows refused the display a size it offers, or its refresh rate
    /// while the desktop was away ([`note_settled`]): it is tried again once
    /// the user's desktop, away before, is back. Whether
    /// it was away when last asked, and when to ask next.
    refused: Option<(bool, Instant)>,
    proving: Option<Proving>,
    /// The second screen that captured its first image: the capture
    /// generation and the output. The stage opening that same output again
    /// in that generation (a recovery reopen) does not prove it again: a new
    /// proof hid a display gone dark from the watchdog and then fell back
    /// to the mirror. Another output, a new attachment or a detach seen in
    /// between clears it, and the display proves itself again.
    proven: Option<(u64, ProofOutput)>,
    /// The output the running proof is for, when the reconciliation named it.
    proving_output: Option<ProofOutput>,
    /// Why the second screen last failed, for the log and the backend.
    failure: Option<&'static str>,
    /// The failure saved for later app runs.
    memory: Memory,
    /// This app run's Enable took the built-in panel away.
    panel_lost_this_run: bool,
    /// Windows refused the mirror's screen from the card EternalMonitor
    /// captures on, which the display configuration then wired to another
    /// card: see [`note_mirror_refused`].
    mirror_refused: Option<MirrorRefusal>,
    /// A failure not saved because the mirror was blocked: the next
    /// connection tries the second screen again, no sooner than
    /// `blocked_retry_at` when that is set.
    retry_blocked: bool,
    blocked_retry_at: Option<Instant>,
    /// The last failure came while the user's desktop was away (see
    /// [`desktop_away`]): once it is back, a connected viewer gets the
    /// second screen again. When to look at the desktop next.
    retry_when_back: Option<Instant>,
    /// The last failure lost the desktop with the user's desktop there: until
    /// then, Windows saying it was away after all (see [`LATE_AWAY_WINDOW`])
    /// tries the second screen again once it is back. When to ask next.
    late_away_until: Option<Instant>,
    late_away_check: Option<Instant>,
    /// The graphics cards and the screens' wiring, as last read off the
    /// transport loop: see [`facts`].
    facts: facts::Cache,
    /// Whether Second screen mirrors on this Windows without turning the
    /// driver on ([`note_windows`]).
    windows: Windows,
    /// When a connection last began mirroring for that, for the iPad's
    /// notice ([`windows_notice`]).
    windows_held_at: Option<Instant>,
    /// The driver tasks' health in a unit test, in place of the app's
    /// ([`State::task_health`]): tests running at once share the app's.
    #[cfg(test)]
    task_health: Option<crate::vdd::VddTaskHealth>,
    /// Whether the user's desktop is away, as an end-to-end test's fake
    /// display says in place of Windows: see [`desktop_away`].
    #[cfg(any(test, debug_assertions))]
    fake_desktop_away: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl State {
    /// `blocked`: [`mirror_blocked_now`], read for this decision when
    /// [`State::decides_on_mirror`] says it needs it.
    /// `secure`: capture says a secure screen holds the desktop now
    /// ([`CaptureBlock::SecureDesktop`]).
    ///
    /// [`CaptureBlock::SecureDesktop`]: crate::capture::recovery::CaptureBlock::SecureDesktop
    pub(crate) fn step(
        &mut self,
        selected: bool,
        status: &mut VddStatus,
        connected: bool,
        now: Instant,
        blocked: bool,
        secure: bool,
    ) -> Step {
        self.memory.retry_clear(now);
        if !selected {
            if self.memory.forget(now, false) {
                tracing::info!(
                    "Another mode was chosen — the second screen is tried afresh when it is \
                     chosen again"
                );
            }
            *self = State {
                last_toggle: self.last_toggle,
                attaching: self.attaching,
                memory: std::mem::take(&mut self.memory),
                mirror_refused: self.mirror_refused.take(),
                facts: std::mem::take(&mut self.facts),
                // A failed start is tried afresh too.
                windows: match self.windows {
                    Windows::Failed(_) => Windows::Tried,
                    windows => windows,
                },
                #[cfg(test)]
                task_health: self.task_health,
                #[cfg(any(test, debug_assertions))]
                fake_desktop_away: self.fake_desktop_away.take(),
                ..State::default()
            };
            return Step::Nothing;
        }
        if let Some(reason) = self.fail_unproven(status, now, blocked) {
            return Step::Fallback(reason);
        }
        self.watch_late_away(*status, now, secure);
        self.retry_if_back(status, connected, now, secure);
        match *status {
            // Before any saved failure: trying again can't help.
            VddStatus::WaitingForClient if connected && self.windows == Windows::NoDriver => {
                *status = VddStatus::Failed;
                self.failure = Some(WINDOWS_10);
                self.windows_held_at = Some(now);
                log_windows_hold(self.windows);
                Step::Nothing
            }
            VddStatus::WaitingForClient if connected => {
                let held = self.memory.hold(now);
                // A blocked mirror is no reason to take the panel again.
                let hold = if held.is_some_and(|hold| hold.until_chosen) {
                    held
                } else if blocked {
                    if let Some(hold) = held {
                        tracing::info!(
                            reason = hold.reason,
                            failures = hold.failures,
                            "The second screen failed on this PC before, but Windows won't let \
                             EternalMonitor mirror the screen either — trying the second screen"
                        );
                    }
                    None
                } else {
                    held.or_else(|| self.memory.hold_for_rule(now))
                };
                if let Some(hold) = hold {
                    *status = VddStatus::Failed;
                    self.failure = Some(hold.reason);
                    log_hold(hold);
                    return Step::Nothing;
                }
                // Tried again after a failure on Windows 10.
                if matches!(self.windows, Windows::Failed(_)) {
                    self.windows = Windows::Tried;
                }
                *status = VddStatus::Attaching;
                self.attaching = true;
                self.retry_when_back = None;
                Step::Attach
            }
            VddStatus::Active if connected => {
                self.viewer_left_at = None;
                self.release_requested = false;
                if std::mem::take(&mut self.switch_pending) {
                    Step::Switch
                } else if std::mem::take(&mut self.kept_met) || self.back_since_refused(now, secure)
                {
                    Step::CheckKept
                } else {
                    Step::Nothing
                }
            }
            VddStatus::Active if !self.release_requested => {
                let left = *self.viewer_left_at.get_or_insert(now);
                if now.duration_since(left) < RELEASE_GRACE {
                    return Step::Nothing;
                }
                self.viewer_left_at = None;
                self.switch_pending = false;
                self.release_requested = true;
                Step::Release
            }
            _ => Step::Nothing,
        }
    }

    /// Whether this tick decides something that depends on the mirror
    /// being blocked: whether a saved failure or a manifest rule holds a
    /// connection on the mirror, or whether a failed proof is saved.
    fn decides_on_mirror(
        &self,
        selected: bool,
        status: VddStatus,
        connected: bool,
        now: Instant,
    ) -> bool {
        selected
            && (self.unproven(now).is_some()
                || (status == VddStatus::WaitingForClient && connected))
    }

    /// Why the second screen failed its proof by `now`, if it did: a
    /// capture error, or no image within [`PROVE_TIMEOUT`] of the switch.
    fn unproven(&self, now: Instant) -> Option<&'static str> {
        let proving = self.proving?;
        if proving.capture_failed {
            Some("duplication_failed")
        } else if now.duration_since(proving.since) >= PROVE_TIMEOUT {
            Some(if proving.persistent {
                "duplication_failed"
            } else {
                "no_frames"
            })
        } else {
            None
        }
    }

    /// End a second screen that failed to prove itself ([`State::unproven`]).
    /// Returns why. `blocked`: see [`State::remember`].
    fn fail_unproven(
        &mut self,
        status: &mut VddStatus,
        now: Instant,
        blocked: bool,
    ) -> Option<&'static str> {
        let reason = self.unproven(now)?;
        let proving = self.proving?;
        *self = State {
            last_toggle: self.last_toggle,
            attaching: self.attaching,
            failure: Some(reason),
            memory: std::mem::take(&mut self.memory),
            mirror_refused: self.mirror_refused.take(),
            facts: std::mem::take(&mut self.facts),
            windows: self.windows,
            #[cfg(test)]
            task_health: self.task_health,
            #[cfg(any(test, debug_assertions))]
            fake_desktop_away: self.fake_desktop_away.take(),
            ..State::default()
        };
        *status = VddStatus::Failed;
        let passing = proving.interrupted || proving.call_pending || proving.losses > LOSS_LIMIT;
        self.remember(reason, now, passing, blocked);
        self.after_desktop_loss(reason, proving, now, blocked);
        Some(reason)
    }

    /// A second screen that showed no picture after Windows took its
    /// desktop away: the lock screen, a UAC prompt or Ctrl+Alt+Del can take
    /// the input before Windows says so, so the desktop may still read as
    /// the user's at the failure. When the loss came while the desktop was
    /// away, try again once it is back, as for a failure while it is away.
    /// Otherwise watch for Windows to say so within [`LATE_AWAY_WINDOW`].
    /// Neither for a driver call that didn't return, a display that keeps
    /// dropping out, or a failure [`State::remember`] already set a retry
    /// for.
    fn after_desktop_loss(
        &mut self,
        reason: &'static str,
        proving: Proving,
        now: Instant,
        blocked: bool,
    ) {
        let desktop_loss = reason == "no_frames"
            && proving.interrupted
            && !proving.call_pending
            && proving.losses <= LOSS_LIMIT;
        if !desktop_loss || blocked || self.retry_when_back.is_some() {
            return;
        }
        if proving.away_seen {
            tracing::info!(
                reason,
                "The second screen lost the desktop while Windows had it away — trying the \
                 second screen again now that the desktop is back"
            );
            self.retry_when_back = Some(now);
        } else {
            self.late_away_until = Some(now + LATE_AWAY_WINDOW);
            self.late_away_check = None;
        }
    }

    /// While a failure that lost the desktop waits (see
    /// [`State::after_desktop_loss`]): a secure screen or the displays off
    /// now means that was the cause, and the second screen is tried again
    /// once the desktop is back. Once per failure, and only while it is still
    /// the failure: Try again, another mode or a retry ends the wait.
    fn watch_late_away(&mut self, status: VddStatus, now: Instant, secure: bool) {
        let Some(until) = self.late_away_until else {
            return;
        };
        if status != VddStatus::Failed || now >= until {
            self.late_away_until = None;
            self.late_away_check = None;
            return;
        }
        if !secure && self.late_away_check.is_some_and(|at| now < at) {
            return;
        }
        self.late_away_check = Some(now + DESKTOP_CHECK);
        if secure || self.desktop_away() {
            self.late_away_until = None;
            self.late_away_check = None;
            tracing::info!(
                reason = self.failure.unwrap_or("no_frames"),
                "Windows took the desktop away just after the second screen failed — trying \
                 the second screen again once the desktop is back"
            );
            self.retry_when_back = Some(now + DESKTOP_CHECK);
        }
    }

    /// After a failure while the desktop was away, try the second screen
    /// again for a connected viewer once the desktop is back. Without this
    /// the app run stayed on the mirror after the PC was unlocked or its
    /// displays woke, until the user clicked Try again. Windows is asked at
    /// most once a second: this runs on the transport loop.
    fn retry_if_back(
        &mut self,
        status: &mut VddStatus,
        connected: bool,
        now: Instant,
        secure: bool,
    ) {
        let due = self.retry_when_back.is_some_and(|at| now >= at);
        if !due || !connected || !matches!(status, VddStatus::Failed | VddStatus::TaskFailed) {
            return;
        }
        if secure || self.desktop_away() {
            self.retry_when_back = Some(now + DESKTOP_CHECK);
            return;
        }
        self.retry_when_back = None;
        tracing::info!(
            reason = self.failure.unwrap_or("no_frames"),
            "The desktop is back after the second screen failed while it was away — trying \
             the second screen again"
        );
        *status = VddStatus::WaitingForClient;
        self.failure = None;
    }

    /// Whether the desktop is back after Windows refused the display its
    /// size or refresh rate, as it can while the PC is locked. Asked as
    /// [`Self::retry_if_back`] asks.
    fn back_since_refused(&mut self, now: Instant, secure: bool) -> bool {
        let Some((was_away, _)) = self.refused.filter(|(_, next)| now >= *next) else {
            return false;
        };
        let away = secure || self.desktop_away();
        self.refused = Some((away, now + DESKTOP_CHECK));
        was_away && !away
    }

    /// Save the failure for later connections and app runs, unless
    /// something that passes may explain it: then only this app run keeps
    /// mirroring, as before, or, when the desktop is away now, until it is
    /// back. Nor while the mirror is `blocked`, as
    /// [`mirror_blocked_now`] read it for this failure: then the next
    /// connection tries the second screen again.
    fn remember(&mut self, reason: &'static str, now: Instant, interrupted: bool, blocked: bool) {
        self.clear_blocked_retry();
        self.retry_when_back = None;
        if blocked {
            tracing::info!(
                reason,
                "The second screen failed while Windows won't let EternalMonitor mirror the \
                 screen — not remembering it, so the next connection tries the second screen again"
            );
            self.retry_blocked = true;
            return;
        }
        let away = self.desktop_away();
        if interrupted || away {
            tracing::info!(
                reason,
                away,
                "The second screen failed while Windows withheld the desktop or the display may \
                 have been asleep — not remembering it beyond this app run"
            );
            self.memory.excuse();
            if away {
                self.retry_when_back = Some(now);
            }
            return;
        }
        if let Some(hold) = self.memory.note_failure(reason, now) {
            tracing::info!(
                reason,
                failures = hold.failures,
                retry_in_s = hold.retry_in.as_secs(),
                "Remembering that the second screen failed on this PC — Second screen sessions \
                 mirror until it is tried again"
            );
        }
    }

    /// The display took the built-in panel away: save that until Second
    /// screen is chosen again. Neither a blocked mirror nor a withheld
    /// desktop excuses it, since trying again takes the panel again.
    #[cfg(any(windows, test, debug_assertions))]
    fn remember_panel_lost(&mut self, now: Instant) {
        self.clear_blocked_retry();
        if let Some(hold) = self.memory.note_failure(PANEL_LOST, now) {
            tracing::info!(
                reason = PANEL_LOST,
                failures = hold.failures,
                "Remembering that the second screen took the built-in screen away on this PC — \
                 Second screen sessions mirror until Second screen is chosen again"
            );
        }
    }

    /// [`desktop_away`], or what the fake display an end-to-end test
    /// installed says.
    fn desktop_away(&self) -> bool {
        #[cfg(any(test, debug_assertions))]
        if let Some(away) = &self.fake_desktop_away {
            return away.load(std::sync::atomic::Ordering::Relaxed);
        }
        desktop_away()
    }

    /// Whether a capture restart with no viewer is still in the reconnect grace.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn keep_without_viewer(&self) -> bool {
        !self.release_requested
    }

    fn clear_blocked_retry(&mut self) {
        self.retry_blocked = false;
        self.blocked_retry_at = None;
    }

    /// The display is turned off and on: a proof started for it before is
    /// not judged while it is off. Its picture is proved afresh once it is
    /// back.
    fn forget_proof(&mut self) {
        self.proving = None;
        self.proving_output = None;
        self.proven = None;
    }

    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn note_toggle(&mut self, now: Instant) {
        self.last_toggle = Some(now);
        self.release_requested = false;
    }

    /// On Windows 10, a start that failed with this `reason`, after its
    /// failure was recorded as usual: the iPad gets the mirror, and both
    /// notices say Second screen needs Windows 11. Later connections mirror
    /// with them until the second screen is tried again, when it would have
    /// been for that failure. Not when the device's `problem` or the driver
    /// tasks name a more specific cause ([`no_specific_cause`]): the failure
    /// keeps what it has on Windows 11.
    #[cfg(any(windows, test, debug_assertions))]
    fn windows_10_failed(
        &mut self,
        reason: &'static str,
        problem: Option<crate::vdd_device::VddProblem>,
        now: Instant,
    ) {
        if self.windows != Windows::Tried || !no_specific_cause(problem, self.task_health()) {
            return;
        }
        tracing::info!(
            reason,
            "The second screen couldn't start on Windows 10 — mirroring the primary display \
             until it is tried again"
        );
        self.windows = Windows::Failed(reason);
        self.failure = Some(WINDOWS_10_FAILED);
        self.windows_held_at = Some(now);
    }

    /// A Windows 10 hold whose failure has a more specific cause now, found
    /// after the failure (the device's `problem`, or the driver tasks): it
    /// ends as if the cause had been known then. The failure is the one
    /// 0.3.4 kept, with its notice and handling, and nothing says Second
    /// screen needs Windows 11.
    fn note_cause(&mut self, problem: Option<crate::vdd_device::VddProblem>) {
        let Windows::Failed(reason) = self.windows else {
            return;
        };
        if no_specific_cause(problem, self.task_health()) {
            return;
        }
        tracing::info!(
            reason,
            ?problem,
            health = ?self.task_health(),
            "The failed second screen start has a more specific cause than Windows 10 — no \
             longer saying Second screen needs Windows 11"
        );
        self.windows = Windows::Tried;
        if self.failure == Some(WINDOWS_10_FAILED) {
            self.failure = Some(reason);
        }
    }

    /// The driver tasks' health ([`crate::vdd::task_health`]); in a unit
    /// test, the test's own.
    fn task_health(&self) -> crate::vdd::VddTaskHealth {
        #[cfg(test)]
        return self.task_health.unwrap_or(crate::vdd::VddTaskHealth::Ok);
        #[cfg(not(test))]
        crate::vdd::task_health()
    }

    #[cfg(any(windows, test, debug_assertions))]
    fn toggle_delay(&self, now: Instant, retry_task: bool) -> Duration {
        // Keep the worker's existing backoff on a task retry. Connect
        // can still wait for an earlier Disable once this gap has passed.
        let gap = if retry_task && self.task_health() == crate::vdd::VddTaskHealth::NotResponding {
            crate::vdd::STUCK_COOLDOWN
        } else {
            MIN_TOGGLE_GAP
        };
        self.last_toggle.map_or(Duration::ZERO, |at| {
            (at + gap).saturating_duration_since(now)
        })
    }
}

/// The transport's decision for this tick. Status before state, the order
/// every caller locks them in.
pub(crate) fn next_step(shared: &SharedControl, now: Instant) -> Step {
    #[cfg(all(windows, not(test)))]
    wake_for_viewer(shared, now);
    note_cause(shared);
    // A tablet generation has no stream to move onto the display, even while
    // the restart that brings Second screen back is on its way.
    let selected = shared.second_screen_chosen() && !shared.tablet_mode;
    let connected = shared.client_heard();
    let blocked = mirror_blocked_now(shared, |status, state| {
        state.decides_on_mirror(selected, status, connected, now)
    });
    let secure =
        *shared.capture_block.lock() == Some(crate::capture::recovery::CaptureBlock::SecureDesktop);
    let step = {
        let mut status = shared.vdd_status.lock();
        let mut state = shared.second_screen.lock();
        let step = state.step(selected, &mut status, connected, now, blocked, secure);
        if state.pending_enable && selected && !state.attaching {
            if connected {
                state.viewer_left_at = None;
            } else if now.duration_since(*state.viewer_left_at.get_or_insert(now)) >= RELEASE_GRACE
            {
                state.pending_enable = false;
                state.viewer_left_at = None;
                drop((state, status));
                send(shared, Command::ReleasePending);
            }
        }
        step
    };
    // The same iPad with nothing to change: nothing, as before resolutions
    // could be chosen. The worker decides again when it runs.
    if step == Step::CheckKept && super::reuse_vdd(shared) == super::Reuse::Keep {
        return Step::Nothing;
    }
    step
}

/// A connection or a capture restart met the second screen kept from
/// before: the next step checks it ([`Step::CheckKept`]).
pub(crate) fn note_kept_met(shared: &SharedControl) {
    if shared.vdd_output.lock().is_some() && *shared.vdd_status.lock() == VddStatus::Active {
        shared.second_screen.lock().kept_met = true;
    }
}

/// A new capture generation ends a second screen that already failed to
/// prove itself, before anything else: a supervisor restart (a capture
/// error that ended the stage, or the watchdog) must not erase the failure.
/// Returns why it failed.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn take_unproven(shared: &SharedControl, now: Instant) -> Option<&'static str> {
    let blocked = mirror_blocked_now(shared, |_, state| state.unproven(now).is_some());
    let mut status = shared.vdd_status.lock();
    shared
        .second_screen
        .lock()
        .fail_unproven(&mut status, now, blocked)
}

/// Whether the second screen is still proving itself. Nothing is sent from
/// it meanwhile, so the watchdog leaves the verdict to [`next_step`] and
/// [`take_unproven`].
pub(crate) fn proving(shared: &SharedControl) -> bool {
    shared.second_screen.lock().proving.is_some()
}

/// The pipeline's generation that showed the second screen's first picture,
/// while it is on.
pub(crate) fn proven(shared: &SharedControl) -> Option<u64> {
    let active = *shared.vdd_status.lock() == VddStatus::Active;
    let state = shared.second_screen.lock();
    let (generation, _) = state.proven.as_ref().filter(|_| active)?;
    Some(*generation)
}

/// The one log line for a connection that mirrors because the second screen
/// failed on this PC before. Diagnostics count `second_screen_fallback=remembered`.
fn log_hold(hold: Hold) {
    if hold.until_chosen {
        tracing::info!(
            second_screen_fallback = "remembered",
            reason = hold.reason,
            failures = hold.failures,
            "The second screen took the built-in screen away on this PC before — mirroring the \
             primary display until Second screen is chosen again, or the user clicks Try again"
        );
        return;
    }
    tracing::info!(
        second_screen_fallback = "remembered",
        reason = hold.reason,
        failures = hold.failures,
        retry_in_s = hold.retry_in.as_secs(),
        "The second screen failed on this PC before — mirroring the primary display until it \
         is tried again later, or the user clicks Try again"
    );
}

/// The one log line for a connection that mirrors on Windows 10 without
/// trying (see [`Windows`]). It is expected, not a new failure, so it has no
/// `second_screen_fallback` field: the daily check counts those. Its
/// `second_screen_hold` field names it in the session summary: `no_driver`
/// with no driver, and `remembered` after a failed start
/// ([`Windows::summary`]).
pub(crate) fn log_windows_hold(windows: Windows) {
    tracing::info!(
        second_screen_hold = windows.summary(),
        reason = WINDOWS_10,
        driver = if matches!(windows, Windows::Failed(_)) {
            "start_failed"
        } else {
            "missing"
        },
        "Second screen held: needs Windows 11 — mirroring the primary display without turning \
         the display driver on"
    );
}

/// Records, at startup, whether this Windows can run the display driver
/// (see [`driver_supports_windows`]) and, below Windows 11, whether the
/// driver is `installed`: Windows 10 tries it when it is.
#[cfg(any(windows, test))]
pub(crate) fn note_windows(
    shared: &SharedControl,
    build: Option<u32>,
    forced: bool,
    installed: bool,
) {
    let windows = if driver_supports_windows(build, forced) {
        Windows::Supported
    } else if installed {
        Windows::Tried
    } else {
        Windows::NoDriver
    };
    if !driver_supports_windows(build, false) {
        if forced {
            tracing::info!(
                "Windows is older than Windows 11, but {WINDOWS_10_OVERRIDE} asks to try Second \
                 screen anyway"
            );
        } else if installed {
            tracing::info!(
                "Windows is older than Windows 11 — Second screen is tried, and after a start that \
                 fails mirrors the primary display until it is tried again"
            );
        } else {
            tracing::info!(
                "Windows is older than Windows 11 and has no virtual display driver — Second \
                 screen mirrors the primary display"
            );
        }
    }
    shared.second_screen.lock().windows = windows;
}

/// [`note_windows`] for this PC: its build, the tester's override, and,
/// below Windows 11, whether the driver's device is there. Only a confirmed
/// absence counts as no driver; a read that isn't certain, or doesn't answer
/// within 2 s, tries the driver as 0.3.4 did.
#[cfg(windows)]
pub fn check_windows(shared: &SharedControl) {
    let forced = std::env::var(WINDOWS_10_OVERRIDE).is_ok_and(|value| value.trim() == "1");
    let build = windows_build();
    let installed = driver_supports_windows(build, forced) || {
        let (answer, answered) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("vdd-device-read".into())
            .spawn(move || {
                let _ = answer.send(crate::vdd_device::query_confirmed());
            });
        !matches!(
            spawned.map(|_| answered.recv_timeout(Duration::from_secs(2))),
            Ok(Ok(Some(DeviceState::Missing)))
        )
    };
    note_windows(shared, build, forced, installed);
}

/// Whether this is Windows 11, which adds the second screen by itself. An
/// unknown build counts as one, as for [`driver_supports_windows`].
pub fn on_windows_11() -> bool {
    #[cfg(windows)]
    {
        driver_supports_windows(windows_build(), false)
    }
    #[cfg(not(windows))]
    false
}

/// This PC's Windows build, as the registry names it. Windows 11 keeps
/// "Windows 10" as its product name, so only the build tells them apart.
#[cfg(windows)]
fn windows_build() -> Option<u32> {
    crate::diagnostics::registry_string(
        "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
        "CurrentBuildNumber",
    )
    .trim()
    .parse()
    .ok()
}

/// [`State::note_cause`] for this PC's device and driver tasks as they are
/// now. Everything that says Second screen needs Windows 11 reads the hold
/// after this, so a cause found later ends it everywhere at once.
fn note_cause(shared: &SharedControl) {
    let problem = *shared.vdd_problem.lock();
    shared.second_screen.lock().note_cause(problem);
}

/// The driver tasks' health in this unit test, in place of the app's.
#[cfg(test)]
pub(crate) fn set_task_health(shared: &SharedControl, health: crate::vdd::VddTaskHealth) {
    shared.second_screen.lock().task_health = Some(health);
}

/// Whether Second screen mirrors on this Windows 10 PC without trying (no
/// driver, or a failed start not tried again yet), for the home page and
/// Settings.
pub(crate) fn windows_unsupported(shared: &SharedControl) -> bool {
    note_cause(shared);
    shared.second_screen.lock().windows.held()
}

/// Whether the heartbeat tells the iPad now that Second screen needs
/// Windows 11: for [`WINDOWS_10_IPAD_NOTICE`] after a connection began
/// mirroring for it.
pub(crate) fn windows_notice(shared: &SharedControl, now: Instant) -> bool {
    note_cause(shared);
    let status = *shared.vdd_status.lock();
    let state = shared.second_screen.lock();
    matches!(status, VddStatus::Failed | VddStatus::TaskFailed)
        && matches!(state.failure, Some(WINDOWS_10 | WINDOWS_10_FAILED))
        && state
            .windows_held_at
            .is_some_and(|at| now.saturating_duration_since(at) < WINDOWS_10_IPAD_NOTICE)
}

/// Read the failure an earlier app run saved, for this PC as it is now.
#[cfg(windows)]
pub fn load_memory(shared: &SharedControl) {
    let Some(dir) = crate::settings::app_data_dir() else {
        return;
    };
    let wall = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let fingerprint = memory::Fingerprint::current();
    #[cfg(not(test))]
    if !super::synthetic_requested() {
        shared.sharp_text.turn_on();
        scale::open(shared, &dir);
    }
    let rule = fingerprint.matches_rule(crate::remote_config::current());
    crate::remote_config::note_second_screen_rule(rule);
    let mut memory = Memory::load(
        dir.join(memory::FILE_NAME),
        fingerprint,
        wall,
        Instant::now(),
    );
    memory.set_rule(rule, dir.join(memory::RULE_FILE_NAME));
    let uptime = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000;
    memory.set_boot(wall.saturating_sub(uptime));
    shared.second_screen.lock().memory = memory;
    #[cfg(not(test))]
    display_power::watch();
}

/// A new iPad session in Second screen mode. After a failed start it says
/// why the iPad gets the mirror, or tries again once the wait after a saved
/// failure is over.
pub(crate) fn note_connected(shared: &SharedControl, now: Instant) {
    if shared.presence() == Presence::Buttons {
        return;
    }
    note_cause(shared);
    // A new iPad session meets the display kept since the last one.
    note_kept_met(shared);
    if shared.second_screen.lock().mirror_refused.is_some() {
        facts_cache(shared).refresh(true);
    }
    let blocked = mirror_blocked_now(shared, |status, _| status == VddStatus::Failed);
    let mut status = shared.vdd_status.lock();
    let mut state = shared.second_screen.lock();
    // Nothing to try on this Windows, even when the mirror shows nothing.
    if *status == VddStatus::Failed && state.failure == Some(WINDOWS_10) {
        state.windows_held_at = Some(now);
        let windows = state.windows;
        drop((state, status));
        log_windows_hold(windows);
        return;
    }
    // The mirror would show nothing: the second screen is the only picture.
    // Not after a lost panel: the next try takes it again.
    if *status == VddStatus::Failed && blocked && state.failure != Some(PANEL_LOST) {
        let reason = state.failure.unwrap_or("attach_timeout");
        if let Some(at) = state.blocked_retry_at.filter(|at| now < *at) {
            tracing::info!(
                reason,
                retry_in_s = at.duration_since(now).as_secs(),
                "Client connected, and Windows kept the desktop off the second screen, but \
                 won't let EternalMonitor mirror the screen either — trying the second screen \
                 again later, or when the user clicks Try again"
            );
            return;
        }
        tracing::info!(
            reason,
            "Client connected, and the second screen failed before, but Windows won't let \
             EternalMonitor mirror the screen — trying the second screen again"
        );
        *status = VddStatus::WaitingForClient;
        state.failure = None;
        state.clear_blocked_retry();
        return;
    }
    // The mirror works again: a failure while it didn't keeps this app run
    // on the mirror, as one Windows' desktop excused does.
    state.clear_blocked_retry();
    if *status == VddStatus::Failed && state.memory.saved() {
        match state.memory.hold(now) {
            Some(_) if state.failure == Some(WINDOWS_10_FAILED) => {
                state.windows_held_at = Some(now);
                log_windows_hold(state.windows);
            }
            Some(hold) => log_hold(hold),
            None => {
                tracing::info!(
                    reason = state.failure.unwrap_or("attach_timeout"),
                    "Client connected, and the wait after the second screen failed is over — \
                     trying it again"
                );
                *status = VddStatus::WaitingForClient;
                state.failure = None;
            }
        }
        return;
    }
    let retrying = matches!(*status, VddStatus::Failed | VddStatus::TaskFailed)
        && state.retry_when_back.is_some();
    drop((state, status));
    if retrying {
        tracing::info!(
            "Client connected — the second screen failed while the desktop was away, and is \
             tried again once the desktop is back"
        );
        return;
    }
    if remembered_failure(shared) == Some(WINDOWS_10_FAILED) {
        let windows = {
            let mut state = shared.second_screen.lock();
            state.windows_held_at = Some(now);
            state.windows
        };
        log_windows_hold(windows);
    } else if let Some(reason) = remembered_failure(shared) {
        tracing::info!(
            second_screen_fallback = reason,
            "Client connected, but the second screen failed to start earlier — \
             mirroring the primary display until the user clicks Try again"
        );
    }
}

/// Whether the host tries the failed second screen again by itself later.
pub(crate) fn retries_later(shared: &SharedControl) -> bool {
    let status = *shared.vdd_status.lock();
    let state = shared.second_screen.lock();
    status == VddStatus::Failed
        && state.failure != Some(PANEL_LOST)
        && (state.memory.saved() || state.retry_blocked)
}

/// Windows refused to duplicate the mirror's `screen` from `card`, the card
/// EternalMonitor captures on, and the display configuration then wired the
/// screen to another card: evidence that the mirror may be blocked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MirrorRefusal {
    pub screen: String,
    pub card: AdapterId,
}

/// A refusal of the mirror with that evidence (`Some`), or a mirror capture
/// that works (`None`). A refusal without it (Windows couldn't say which
/// card the screen is on, or it is on the app's own) records nothing:
/// DXGI_ERROR_UNSUPPORTED also comes and goes while the desktop changes
/// mode. On a PC where the mirror works this is never set.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn note_mirror_refused(shared: &SharedControl, refusal: Option<MirrorRefusal>) {
    let mut state = shared.second_screen.lock();
    if refusal.is_none() {
        state.clear_blocked_retry();
    }
    let was = std::mem::replace(&mut state.mirror_refused, refusal);
    let refused = state.mirror_refused.is_some();
    match (&was, &state.mirror_refused) {
        (None, Some(_)) => tracing::info!(
            "Windows won't let EternalMonitor mirror the screen from this graphics card — while \
             the screen stays on the other card, a second screen that fails is tried again at \
             the next connection"
        ),
        (Some(_), None) => tracing::info!("EternalMonitor can mirror the screen again"),
        _ => {}
    }
    let cache = state.facts.clone();
    drop(state);
    if refused {
        cache.refresh(was.is_none());
    }
}

#[cfg(test)]
pub(crate) fn mirror_refused(shared: &SharedControl) -> bool {
    shared.second_screen.lock().mirror_refused.is_some()
}

/// Whether the mirror is blocked now: Windows refused the mirror's screen
/// from the card EternalMonitor captures on ([`note_mirror_refused`]), and
/// a fresh snapshot of the display configuration ([`facts`]) still wires
/// that screen to another card. Never from the last capture alone: Windows
/// may have moved the screen back since, while the second screen ran. A
/// snapshot that is missing, stale or from a read given up on is no
/// evidence: then the decision goes as on any PC where the mirror works.
/// Never reads Windows, so it never waits on a driver: while a refusal is
/// recorded it starts a refresh, every [`facts::REFRESH_EVERY`], for later
/// decisions. Logs only when `deciding` says the caller decides something
/// now.
fn mirror_blocked_now(
    shared: &SharedControl,
    deciding: impl FnOnce(VddStatus, &State) -> bool,
) -> bool {
    let (refusal, cache) = {
        let status = shared.vdd_status.lock();
        let state = shared.second_screen.lock();
        let Some(refusal) = &state.mirror_refused else {
            return false;
        };
        let deciding = deciding(*status, &state);
        (deciding.then(|| refusal.clone()), state.facts.clone())
    };
    cache.refresh(false);
    let Some(refusal) = refusal else {
        return false;
    };
    let facts = cache.fresh();
    let blocked = facts
        .as_ref()
        .is_some_and(|facts| facts.wired_elsewhere(&refusal.screen, refusal.card));
    if !blocked {
        tracing::info!(
            facts = if facts.is_some() {
                "same_card"
            } else {
                "unavailable"
            },
            "Windows refused the mirror before, but doesn't list its screen on another \
             graphics card now — deciding as on any PC where the mirror works"
        );
    }
    blocked
}

fn facts_cache(shared: &SharedControl) -> facts::Cache {
    shared.second_screen.lock().facts.clone()
}

/// Have [`mirror_blocked_now`] find `facts`, as just read.
#[cfg(test)]
pub(crate) fn set_facts(shared: &SharedControl, facts: Option<crate::gpu_preference::GpuFacts>) {
    facts_cache(shared).set(Instant::now(), facts);
}

/// Have refreshes read `facts` in place of Windows.
#[cfg(any(test, debug_assertions))]
pub(crate) fn use_fake_facts(
    shared: &SharedControl,
    facts: std::sync::Arc<Mutex<Option<crate::gpu_preference::GpuFacts>>>,
) {
    let lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
    let read = move || facts.lock().clone();
    let reader = facts::Reader::new(read, lanes, crate::stall::Call::GpuFacts.limits());
    facts_cache(shared).use_reader(reader);
}

/// Why connections mirror instead of extending, after a failed start. The
/// value appears as `second_screen_fallback=` in the log, which the
/// diagnostics upload sends as is.
pub(crate) fn remembered_failure(shared: &SharedControl) -> Option<&'static str> {
    note_cause(shared);
    let status = *shared.vdd_status.lock();
    let failure = shared.second_screen.lock().failure;
    match status {
        VddStatus::Failed => Some(failure.unwrap_or("attach_timeout")),
        VddStatus::TaskFailed => Some(failure.unwrap_or("enable_failed")),
        _ => None,
    }
}

/// [`remembered_failure`] for the home page's notice, where a lost panel
/// from before the last restart is [`PANEL_LOST_BEFORE`]: only one that is
/// still off asks for a restart.
pub(crate) fn notice_failure(shared: &SharedControl) -> Option<&'static str> {
    let failure = remembered_failure(shared);
    let state = shared.second_screen.lock();
    if failure == Some(PANEL_LOST) && !state.panel_lost_this_run && !state.memory.panel_lost_now() {
        return Some(PANEL_LOST_BEFORE);
    }
    failure
}

/// The user asked to try again: a failed start, or one whose thread is gone,
/// is tried once more at the next connection, and a saved failure is
/// forgotten.
pub(crate) fn retry(shared: &SharedControl) {
    let mut status = shared.vdd_status.lock();
    let mut state = shared.second_screen.lock();
    if state.memory.forget(Instant::now(), true) {
        tracing::info!("Try again — the second screen is tried afresh at the next connection");
    }
    let stale = *status == VddStatus::Attaching && !state.attaching;
    if stale || matches!(*status, VddStatus::Failed | VddStatus::TaskFailed) {
        *status = VddStatus::WaitingForClient;
        state.failure = None;
        state.clear_blocked_retry();
    }
    if matches!(state.windows, Windows::Failed(_)) {
        state.windows = Windows::Tried;
    }
}

/// The display attached and is the stream's next source.
pub fn note_attached(shared: &SharedControl, device_name: String) {
    *shared.vdd_output.lock() = Some(device_name);
    let mut status = shared.vdd_status.lock();
    *status = VddStatus::Active;
    let mut state = shared.second_screen.lock();
    state.switch_pending = true;
    state.proving = None;
    state.proven = None;
    state.proving_output = None;
}

/// The managed display was seen off the desktop: one that comes back, even
/// under the same name, proves itself again.
#[cfg(any(windows, test))]
pub(crate) fn note_detached(publisher: Publisher) {
    let mut state = publisher.shared.second_screen.lock();
    publisher.publish(|_| state.proven = None);
}

/// A listing of the outputs (see [`super::listing`]): a second screen whose
/// output it does not show as it was (absent, or its name under another
/// adapter) proves itself again when it is back, as after
/// [`note_detached`].
pub(crate) fn observe_listing(shared: &SharedControl, outputs: &[super::OutputInfo]) {
    judge_listing(&mut shared.second_screen.lock(), outputs);
}

/// [`observe_listing`] for one a capture pipeline made, while it runs.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn observe_capture_listing(publisher: Publisher, outputs: &[super::OutputInfo]) {
    // Capture can reach desktop duplication before the transport's next tick.
    #[cfg(all(windows, not(test)))]
    wake_for_viewer(publisher.shared, Instant::now());
    let mut state = publisher.shared.second_screen.lock();
    publisher.publish(|_| judge_listing(&mut state, outputs));
}

fn judge_listing(state: &mut State, outputs: &[super::OutputInfo]) {
    let shows = |(adapter, name): &ProofOutput| {
        outputs
            .iter()
            .any(|output| output.adapter_id == *adapter && &output.device_name == name)
    };
    if state
        .proven
        .as_ref()
        .is_some_and(|(_, output)| !shows(output))
    {
        state.proven = None;
    }
    if state
        .proving_output
        .as_ref()
        .is_some_and(|output| !shows(output))
    {
        state.proving_output = None;
    }
}

/// The driver's outputs, judged as every listing is (see
/// [`observe_listing`]).
#[cfg(any(windows, test, debug_assertions))]
fn listed(shared: &SharedControl, driver: &impl Driver) -> Vec<OutputInfo> {
    let outputs = driver.outputs();
    observe_listing(shared, &outputs);
    outputs
}

/// [`note_attached`], unless the mode changed or quitting began. The mode
/// is held while the display is recorded, so a mode change either comes
/// first and is seen here, or comes after, and its capture generation finds
/// the display to turn off.
#[cfg(any(windows, test, debug_assertions))]
fn note_attached_if_selected(shared: &SharedControl, device_name: String) -> bool {
    let mode = shared.capture_target.lock();
    let tablet = shared
        .tablet_requested
        .load(std::sync::atomic::Ordering::SeqCst);
    if *mode != CaptureTarget::VirtualExtended || tablet || quitting(shared) {
        return false;
    }
    note_attached(shared, device_name);
    true
}

/// Capture `generation` streams the second screen from `now`. The first
/// generation after the switch starts the [`PROVE_TIMEOUT`] deadline; a
/// later one inherits it, and any capture failure, until an image arrives.
pub fn start_proving(shared: &SharedControl, generation: u64, now: Instant) {
    start_proving_on(&mut shared.second_screen.lock(), generation, now, None);
}

/// [`start_proving`] for a capture that met the second screen kept from
/// before on `output`: the connected iPad's modes and choice are checked
/// against it too (see [`note_kept_met`]). None once its pipeline is over.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn start_proving_kept(publisher: Publisher, output: ProofOutput) -> Option<()> {
    let shared = publisher.shared;
    let kept = shared.vdd_output.lock().is_some();
    let status = shared.vdd_status.lock();
    let mut state = shared.second_screen.lock();
    publisher.publish(|_| {
        start_proving_on(
            &mut state,
            publisher.generation,
            Instant::now(),
            Some(output),
        );
        state.kept_met |= kept && *status == VddStatus::Active;
    })
}

/// [`start_proving`] for the second screen on `output`. The generation that
/// proved that output is not asked again.
fn start_proving_on(state: &mut State, generation: u64, now: Instant, output: Option<ProofOutput>) {
    if state.proving.is_none() {
        let proven = output.as_ref().is_some_and(|output| {
            state
                .proven
                .as_ref()
                .is_some_and(|(by, on)| *by == generation && on == output)
        });
        if proven {
            return;
        }
        state.proven = None;
    }
    state.proving_output = output;
    match state.proving.as_mut() {
        // A call the earlier generation still waits on is not this one's,
        // and its guard can no longer clear the flag.
        Some(proving) => {
            if proving.generation != generation {
                proving.generation = generation;
                proving.call_pending = false;
            }
        }
        None => {
            state.proving = Some(Proving {
                generation,
                since: now,
                capture_failed: false,
                interrupted: false,
                losses: 0,
                persistent: false,
                call_pending: false,
                away_seen: false,
            })
        }
    }
}

/// While the returned guard lives, capture `generation` waits on a
/// time-limited driver call (see `crate::stall`). The proof's deadline may
/// pass meanwhile and end the attempt, but that failure is not remembered:
/// the call's own limit decides about the driver, and its timeout lands
/// after the proof is gone.
pub fn driver_call(shared: &SharedControl, generation: u64) -> DriverCall<'_> {
    set_call_pending(shared, generation, true);
    DriverCall { shared, generation }
}

pub struct DriverCall<'a> {
    shared: &'a SharedControl,
    generation: u64,
}

impl Drop for DriverCall<'_> {
    fn drop(&mut self) {
        set_call_pending(self.shared, self.generation, false);
    }
}

fn set_call_pending(shared: &SharedControl, generation: u64, pending: bool) {
    if let Some(proving) = shared.second_screen.lock().proving.as_mut() {
        if proving.generation == generation {
            proving.call_pending = pending;
        }
    }
}

/// Capture `generation` captured a real image, ready for the encoder.
pub fn note_image(shared: &SharedControl, generation: u64) {
    let mut state = shared.second_screen.lock();
    if let Some(proving) = state.proving.filter(|p| p.generation == generation) {
        state.proving = None;
        state.proven = state
            .proving_output
            .take()
            .map(|output| (generation, output));
        tracing::info!(
            after_ms = proving.since.elapsed().as_millis() as u64,
            "Second screen captured its first image — streaming it"
        );
        if state.memory.forget(Instant::now(), true) {
            tracing::info!("The second screen works on this PC again — forgetting its failure");
        }
    }
}

/// Capture `generation` failed to open or read its display, for example
/// DuplicateOutput returned DXGI_ERROR_UNSUPPORTED. On the second screen,
/// before its first image, that ends the attempt at the next tick, or when
/// the next capture generation starts.
pub fn note_capture_error(shared: &SharedControl, generation: u64) {
    let mut state = shared.second_screen.lock();
    if let Some(proving) = state.proving.as_mut() {
        if proving.generation == generation {
            proving.capture_failed = true;
        }
    }
}

/// Capture `generation` lost the desktop for a passing reason (see
/// [`super::recovery::passing_error`]). A second screen that fails its proof
/// before capture gets it back is not remembered beyond this app run.
pub fn note_interruption(shared: &SharedControl, generation: u64) {
    // Copied out first: an `if let` on the lock would hold it through the
    // call, which locks it again.
    #[cfg(any(test, debug_assertions))]
    let fake_away = shared.second_screen.lock().fake_desktop_away.clone();
    #[cfg(any(test, debug_assertions))]
    if let Some(away) = fake_away {
        let away = away.load(std::sync::atomic::Ordering::Relaxed);
        note_interruption_while(shared, generation, away);
        return;
    }
    note_interruption_while(shared, generation, desktop_away());
}

/// [`note_interruption`], `away` from the user's desktop or not.
fn note_interruption_while(shared: &SharedControl, generation: u64, away: bool) {
    if let Some(proving) = shared.second_screen.lock().proving.as_mut() {
        if proving.generation == generation {
            proving.interrupted = true;
            proving.away_seen |= away;
            if !away {
                proving.losses += 1;
                proving.capture_failed |= proving.losses > LOSS_LIMIT;
            }
        }
    }
}

/// Capture `generation` got the desktop back after an interruption, whatever
/// the retries before returned: the proof starts over from `now`, so nothing
/// is decided before the second screen has had its full time to show a
/// picture.
pub fn note_recovery(shared: &SharedControl, generation: u64, now: Instant) {
    if let Some(proving) = shared.second_screen.lock().proving.as_mut() {
        if proving.generation == generation {
            proving.interrupted = false;
            proving.persistent = false;
            proving.since = now;
        }
    }
}

/// Capture `generation` failed with an error that does not pass: whatever
/// interrupted the proof before, a failure now is the PC's.
pub fn note_persistent_error(shared: &SharedControl, generation: u64) {
    if let Some(proving) = shared.second_screen.lock().proving.as_mut() {
        if proving.generation == generation {
            proving.interrupted = false;
            proving.persistent = true;
        }
    }
}

/// Capture `generation` is still getting the desktop back after a loss, and
/// its last try failed with an error that passes, such as another capturing
/// app: whatever failed before, a failure now is not the PC's. It is not
/// another loss.
pub fn note_passing_retry_error(shared: &SharedControl, generation: u64) {
    if let Some(proving) = shared.second_screen.lock().proving.as_mut() {
        if proving.generation == generation {
            proving.interrupted = true;
            proving.persistent = false;
        }
    }
}

/// Whether the user can't be seeing the desktop now: a secure screen (the
/// lock screen, a UAC prompt, Ctrl+Alt+Del) has the input, or Windows turned
/// the displays off. How long the PC sat idle doesn't count: an iPad that
/// connects sends Windows no input.
#[cfg(all(windows, not(test)))]
fn desktop_away() -> bool {
    away(input_desktop().as_deref(), display_power::off())
}

/// Unit tests and other platforms: the desktop is always there.
#[cfg(any(not(windows), test))]
fn desktop_away() -> bool {
    false
}

/// [`desktop_away`] from the input desktop's name (`None` when it can't be
/// opened, as the secure desktop can't) and whether the displays are off
/// (`None` before Windows has said).
#[cfg(any(windows, test))]
fn away(input_desktop: Option<&str>, displays_off: Option<bool>) -> bool {
    input_desktop != Some("Default") || displays_off == Some(true)
}

/// The name of the desktop that has the input, `None` if it can't be opened.
#[cfg(all(windows, not(test)))]
fn input_desktop() -> Option<String> {
    use windows::Win32::Foundation::{BOOL, HANDLE};
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_CONTROL_FLAGS,
        DESKTOP_READOBJECTS, UOI_NAME,
    };
    let desktop =
        unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), BOOL(0), DESKTOP_READOBJECTS) }.ok()?;
    let mut name = [0u16; 64];
    let mut needed = 0u32;
    let named = unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            std::mem::size_of_val(&name) as u32,
            Some(&mut needed),
        )
    };
    let _ = unsafe { CloseDesktop(desktop) };
    named.ok()?;
    let length = name
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(name.len());
    Some(String::from_utf16_lossy(&name[..length]))
}

/// A tablet left open can reconnect all night. Count the break from the
/// end of its last picture session, even if another iPad used the PC since.
#[cfg(any(windows, test))]
#[derive(Default)]
struct PictureViewers {
    current: Option<(u32, u64)>,
    left: std::collections::HashMap<u64, Instant>,
}

#[cfg(any(windows, test))]
impl PictureViewers {
    fn ended(&mut self, now: Instant) {
        if let Some((_, device)) = self.current.take() {
            self.left.insert(device, now);
        }
    }

    fn arrived(&mut self, shared: &SharedControl, now: Instant) -> bool {
        use crate::transport::link::LinkId;
        let session = shared.session.lock();
        if self.current.map(|(id, _)| id) == session.session_id() {
            return false;
        }
        self.ended(now);
        if shared.tablet_mode
            || session.tablet_session()
            || session.presence() != (Presence::Watching { heard: true })
            || session
                .peer()
                .is_some_and(|p| matches!(p.link, LinkId::Browser { .. }))
        {
            return false;
        }
        let (Some(id), Some(info)) = (session.session_id(), session.client_info()) else {
            return false;
        };
        self.current = Some((id, info.device_id));
        self.left
            .retain(|_, at| now.saturating_duration_since(*at) < Duration::from_secs(600));
        !self.left.contains_key(&info.device_id)
    }
}

#[cfg(all(windows, not(test)))]
fn wake_for_viewer(shared: &SharedControl, now: Instant) {
    use windows::Win32::System::Power::{SetThreadExecutionState, ES_DISPLAY_REQUIRED};
    let mut viewers = shared.vdd_worker.viewers.lock();
    if viewers.arrived(shared, now) && display_power::off() == Some(true) && !crate::power::locked()
    {
        // A single wake. The user's display idle timer still applies.
        unsafe { SetThreadExecutionState(ES_DISPLAY_REQUIRED) };
    }
}

/// Whether Windows has the console's displays off, from its
/// GUID_CONSOLE_DISPLAY_STATE notifications. Windows sends the current state
/// as soon as the callback is registered, at app start.
#[cfg(all(windows, not(test)))]
mod display_power {
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::Once;

    use windows::core::GUID;
    use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
    use windows::Win32::System::Power::{
        PowerSettingRegisterNotification, DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
        POWERBROADCAST_SETTING,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_POWERSETTINGCHANGE};

    const CONSOLE_DISPLAY_STATE: GUID = GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47);
    const UNKNOWN: u8 = u8::MAX;
    /// 0 off, 1 on, 2 dimmed.
    static STATE: AtomicU8 = AtomicU8::new(UNKNOWN);

    unsafe extern "system" fn changed(
        _context: *const core::ffi::c_void,
        kind: u32,
        setting: *const core::ffi::c_void,
    ) -> u32 {
        if kind == PBT_POWERSETTINGCHANGE && !setting.is_null() {
            let setting = setting.cast::<POWERBROADCAST_SETTING>();
            let header = unsafe { std::ptr::read_unaligned(setting) };
            if header.PowerSetting == CONSOLE_DISPLAY_STATE && header.DataLength >= 4 {
                let data = unsafe { std::ptr::addr_of!((*setting).Data) }.cast::<u32>();
                let value = unsafe { std::ptr::read_unaligned(data) };
                STATE.store(value.min(2) as u8, Ordering::Relaxed);
            }
        }
        0
    }

    /// Start listening. Later calls do nothing.
    pub(super) fn watch() {
        static WATCH: Once = Once::new();
        WATCH.call_once(|| {
            // Windows keeps both for as long as the app runs.
            let parameters = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(changed),
                Context: std::ptr::null_mut(),
            }));
            let mut registration = std::ptr::null_mut();
            let result = unsafe {
                PowerSettingRegisterNotification(
                    &CONSOLE_DISPLAY_STATE,
                    DEVICE_NOTIFY_CALLBACK,
                    HANDLE((parameters as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast()),
                    &mut registration,
                )
            };
            if result != ERROR_SUCCESS {
                tracing::warn!(
                    error = result.0,
                    "Could not watch the display power state; a failed second screen is \
                     remembered whatever it is"
                );
            }
        });
    }

    pub(super) fn off() -> Option<bool> {
        watch();
        match STATE.load(Ordering::Relaxed) {
            UNKNOWN => None,
            state => Some(state == 0),
        }
    }
}

/// What the virtual display worker is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    /// A viewer arrived: turn the display on beside the mirror.
    Attach,
    /// Turn off the display this host turned on, unless a start claimed it
    /// again since.
    Release,
    /// A viewer left after a timed-out Enable. Check the owner before acting.
    ReleasePending,
    /// The display showed no picture, for this reason: log how Windows sees
    /// it while it is still on, then release it.
    Fallback(&'static str),
    /// A size was picked in the app: bring the display attached now to the
    /// saved choice. Only that: never a start, never a restart.
    Settle,
    /// The user moved the iPad on the home page: move its screen there.
    Arrange,
    /// [`Step::CheckKept`]: apply the reuse rules to the display kept from
    /// before, for the iPad connected now.
    CheckKept,
}

/// The one thread that turns the virtual display on and off, and its queue.
#[derive(Default)]
pub(crate) struct Worker {
    #[cfg(all(windows, not(test)))]
    viewers: Mutex<PictureViewers>,
    queue: Mutex<Queue>,
    wake: Condvar,
    /// The next change waits out [`MIN_TOGGLE_GAP`]: this app takes its
    /// time, not Windows.
    waits: std::sync::atomic::AtomicBool,
    /// Held across each Enable. Quitting takes it after setting
    /// [`Queue::quitting`], so no Enable runs or starts once it has.
    enable: Mutex<()>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// A cancelled start logged its snapshot; see `snapshot_cancelled_attach`.
    #[cfg(any(windows, test, debug_assertions))]
    cancelled_snapshot: std::sync::atomic::AtomicBool,
    /// This app run's Enables on Windows 10, for the start line.
    #[cfg(any(windows, test, debug_assertions))]
    windows_10_enables: std::sync::atomic::AtomicU32,
    /// Only the most recent Windows 10 attempt can receive a driver result.
    windows_10_start: Mutex<Option<std::sync::Arc<Windows10Start>>>,
    /// The fake display an end-to-end test installed, in place of the driver.
    #[cfg(any(test, debug_assertions))]
    fake: Mutex<Option<fake::FakeDisplay>>,
}

#[derive(Default)]
struct Queue {
    commands: VecDeque<Command>,
    quitting: bool,
    /// An Enable may finish late or a Disable failed. This outlives the
    /// capture mode and may be the only record when no output attached.
    cleanup: Option<TaskFailure>,
    #[cfg(any(windows, test, debug_assertions))]
    late: Option<LateEnable>,
    #[cfg(any(windows, test, debug_assertions))]
    started_session: Option<u32>,
}

#[cfg(any(windows, test, debug_assertions))]
struct LateEnable {
    session: u32,
    confirmed: bool,
    /// The desktop was away at the failure or since: if the display never
    /// comes, it is tried again once the desktop is back ([`end_late`]).
    away: bool,
    next: Instant,
    until: Instant,
}

pub(super) fn needs_release(shared: &SharedControl) -> bool {
    shared.vdd_output.lock().is_some() || shared.vdd_worker.queue.lock().cleanup.is_some()
}

/// A display still listed while Windows finishes a Disable is ours to
/// clean up, but cannot safely be captured without a fresh Enable.
#[cfg(any(windows, test, debug_assertions))]
pub(super) fn reusable_output(shared: &SharedControl) -> Option<String> {
    let owned = shared.vdd_output.lock();
    if shared.vdd_worker.queue.lock().cleanup.is_some() {
        return None;
    }
    owned.clone()
}

/// The display [`reusable_output`] names among `outputs`, for capture to
/// reuse: only on the virtual display's own active path, paired one-to-one
/// with the outputs and no copy. Windows can give its old name to a PC's
/// monitor.
#[cfg(any(windows, test, debug_assertions))]
pub(super) fn owned_output(
    shared: &SharedControl,
    outputs: &[OutputInfo],
    name: &str,
) -> Option<OutputInfo> {
    identified_output(outputs, &capture_paths(shared)?).filter(|output| output.device_name == name)
}

/// The desktop's active paths, as capture reads them: the installed fake
/// display's in a debug build, else Windows'.
#[cfg(any(windows, test, debug_assertions))]
fn capture_paths(shared: &SharedControl) -> Option<Vec<crate::vdd_snapshot::ActivePath>> {
    #[cfg(debug_assertions)]
    if let Some(display) = fake::installed(shared) {
        return display.active_paths();
    }
    let _ = shared;
    #[cfg(windows)]
    {
        crate::vdd_snapshot::active_paths(&mut None)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// A mode change or Stop can race an Enable before it reports a timeout
/// or publishes an output. The worker rechecks ownership after it finishes.
pub(super) fn request_release(shared: &SharedControl) {
    let attaching = shared.second_screen.lock().attaching;
    if attaching || needs_release(shared) {
        send(shared, Command::Release);
    }
}

/// Stop and a terminal pipeline failure leave the app running without a
/// transport. Hand even a pending start to the same worker that owns it.
/// A fresh Start can still claim the display before the worker turns it off.
pub(crate) fn stream_stopped(shared: &SharedControl) {
    #[cfg(all(windows, not(test)))]
    shared.vdd_worker.viewers.lock().ended(Instant::now());
    {
        let mut status = shared.vdd_status.lock();
        let mut state = shared.second_screen.lock();
        if *status == VddStatus::Active {
            *status = VddStatus::WaitingForClient;
        }
        state.viewer_left_at = None;
        state.switch_pending = false;
        state.kept_met = false;
        state.forget_proof();
    }
    request_release(shared);
}

/// Ask the worker to change the display. Returns at once.
pub(crate) fn send(shared: &SharedControl, command: Command) {
    // End-to-end tests: the worker turns a fake display on and off.
    #[cfg(any(test, debug_assertions))]
    if let Some(display) = fake::installed(shared) {
        fake::send(shared, display, command);
        return;
    }
    if !driver_available() {
        without_driver(shared, command);
        return;
    }
    {
        let mut queue = shared.vdd_worker.queue.lock();
        if queue.quitting {
            return;
        }
        queue.commands.push_back(command);
    }
    shared.vdd_worker.wake.notify_one();
    // Unit tests run the queue themselves, with a fake driver.
    #[cfg(windows)]
    if cfg!(test) {
        return;
    }
    #[cfg(windows)]
    if let Err(error) = spawn_worker(shared) {
        warn!(%error, "Could not start the virtual display worker");
        shared.vdd_worker.queue.lock().commands.clear();
        if command == Command::Attach {
            warn!(
                second_screen_fallback = "enable_failed",
                "Could not start the second screen — mirroring the primary display instead"
            );
            fail_start(shared, "enable_failed");
        }
    }
}

/// Unit tests queue commands too; they never reach the installed driver
/// tasks.
fn driver_available() -> bool {
    #[cfg(windows)]
    {
        cfg!(test) || !super::synthetic_requested()
    }
    #[cfg(not(windows))]
    {
        cfg!(test)
    }
}

fn without_driver(shared: &SharedControl, command: Command) {
    match command {
        Command::Attach => {
            tracing::info!(
                second_screen_fallback = "no_driver",
                "No virtual display driver with this capture source — mirroring the primary display"
            );
            fail_start(shared, "no_driver");
        }
        Command::Release | Command::Fallback(_) => *shared.vdd_output.lock() = None,
        Command::Settle | Command::Arrange | Command::CheckKept | Command::ReleasePending => {}
    }
}

fn fail_start(shared: &SharedControl, reason: &'static str) {
    let mut status = shared.vdd_status.lock();
    *status = VddStatus::TaskFailed;
    let mut state = shared.second_screen.lock();
    state.attaching = false;
    state.failure = Some(reason);
}

#[cfg(windows)]
fn spawn_worker(shared: &SharedControl) -> std::io::Result<()> {
    let mut thread = shared.vdd_worker.thread.lock();
    if thread.is_none() {
        let worker = shared.clone();
        *thread = Some(
            std::thread::Builder::new()
                .name("second-screen".into())
                .spawn(move || {
                    run(
                        &worker,
                        &WindowsDriver {
                            shared: &worker,
                            request: Default::default(),
                            windows_10: Default::default(),
                        },
                        super::vdd_attach_timeout(),
                        true,
                    )
                })?,
        );
    }
    Ok(())
}

/// Quitting: once this returns no Enable runs or will start, so the caller's
/// Disable is the last change. Waits for an Enable in flight, then for the
/// worker to exit, both bounded.
pub fn shut_down(shared: &SharedControl) {
    let worker = &shared.vdd_worker;
    worker.queue.lock().quitting = true;
    worker.wake.notify_all();
    if worker.enable.try_lock_for(QUIT_ENABLE_WAIT).is_none() {
        warn!("An Enable of the virtual display is still running — turning it off after it");
    }
    let Some(thread) = worker.thread.lock().take() else {
        return;
    };
    let deadline = Instant::now() + QUIT_JOIN;
    while !thread.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    if thread.is_finished() {
        let _ = thread.join();
    } else {
        warn!("The virtual display worker did not stop in time");
    }
}

/// Quitting, once the window is gone and the display is off: wait up to
/// [`QUIT_SAVE_WAIT`] for the second screen record to be written. A writer
/// that could not start is tried once more; if it still can't, the record
/// is left unwritten rather than written here, where a stalled disk would
/// keep the process alive.
pub fn finish_saving(shared: &SharedControl) {
    finish_saving_within(shared, QUIT_SAVE_WAIT);
}

/// Whether everything asked for was written.
fn finish_saving_within(shared: &SharedControl, wait: Duration) -> bool {
    let resolutions = shared.vdd_resolutions.lock().saver.clone();
    // A disk that keeps refusing it doesn't hold the quit long.
    if !resolutions.flush(wait.min(crate::vdd_settings::RECORD_RETRY)) {
        warn!("Could not save the second screen resolution — quitting without it");
    }
    if !shared
        .desk
        .flush(wait.min(crate::vdd_settings::RECORD_RETRY))
    {
        warn!("Could not save which side the iPad stands on — quitting without it");
    }
    if !shared
        .refresh_rates
        .flush(wait.min(crate::vdd_settings::RECORD_RETRY))
    {
        warn!("Could not save the monitors' refresh rates — quitting without them");
    }
    let ipads = shared.pairing.lock().ipads.savers();
    for saver in ipads {
        if !saver.flush(wait.min(crate::vdd_settings::RECORD_RETRY)) {
            warn!(
                "Could not save which iPads have moved to the new connection — quitting without it"
            );
        }
    }
    let cursor = shared.vdd_cursor.lock().saver.clone();
    if !cursor.flush(wait.min(crate::vdd_settings::RECORD_RETRY)) {
        warn!("Could not keep the virtual display's pointer record — quitting without it");
    }
    let Some(saver) = shared.second_screen.lock().memory.saver() else {
        return true;
    };
    let pending = saver.pending();
    let started = Instant::now();
    let written = saver.flush(wait);
    let waited_ms = started.elapsed().as_millis() as u64;
    match written {
        Err(reason) => warn!(
            waited_ms,
            reason = %reason,
            "Abandoned a pending save of the second screen record — quitting without it"
        ),
        Ok(()) if pending => {
            tracing::info!(waited_ms, "Wrote the second screen record before quitting")
        }
        Ok(()) => {}
    }
    written.is_ok()
}

#[cfg(any(windows, test, debug_assertions))]
fn quitting(shared: &SharedControl) -> bool {
    shared.vdd_worker.queue.lock().quitting
}

/// The worker: one command at a time, until the app quits. With `wait`
/// false it returns once the queue is empty, for tests on a paused clock.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn run(
    shared: &SharedControl,
    driver: &impl Driver,
    attach_timeout: Duration,
    wait: bool,
) {
    loop {
        let start_saving = start_saving(shared, driver.now());
        let look = shared.sharp_text.is_on() && shared.vdd_output.lock().is_some();
        let look = look.then(|| driver.now() + scale::LOOK_EVERY);
        let late = shared.vdd_worker.queue.lock().late.as_ref().map(|l| l.next);
        let next = start_saving.into_iter().chain(look).chain(late).min();
        let command = {
            let mut queue = shared.vdd_worker.queue.lock();
            loop {
                if queue.quitting {
                    drop(queue);
                    scale::put_back(shared, driver);
                    return;
                }
                if let Some(command) = queue.commands.pop_front() {
                    break Some(command);
                }
                if late.is_some_and(|at| driver.now() >= at) {
                    break None;
                }
                if !wait {
                    return;
                }
                match next {
                    Some(at) => {
                        if shared
                            .vdd_worker
                            .wake
                            .wait_until(&mut queue, at)
                            .timed_out()
                        {
                            break None;
                        }
                    }
                    None => shared.vdd_worker.wake.wait(&mut queue),
                }
            }
        };
        let Some(command) = command else {
            if late.is_some_and(|at| driver.now() >= at) {
                check_late(shared, driver);
            } else {
                scale::watch(shared, driver);
            }
            continue;
        };
        shared.second_screen.lock().working = true;
        match command {
            Command::Attach => attach(shared, driver, attach_timeout),
            Command::Settle => settle_attached(shared, driver, attach_timeout),
            Command::Arrange => arrange(shared, driver),
            Command::CheckKept => check_kept(shared, driver, attach_timeout),
            Command::Release => release(shared, driver),
            Command::ReleasePending => release_pending(shared, driver),
            Command::Fallback(reason) => {
                driver.report(Failure::Unproven(reason));
                release(shared, driver);
            }
        }
        shared.second_screen.lock().working = false;
    }
}

/// Start the second screen record's writer if its thread could not start,
/// here where no lock is held. When to try again, if it still can't.
#[cfg(any(windows, test, debug_assertions))]
fn start_saving(shared: &SharedControl, now: Instant) -> Option<Instant> {
    let saver = shared.second_screen.lock().memory.saver()?;
    saver.retry_start(now)
}

/// The window's update loop, and the headless loop, call this at every
/// pass: start the second screen record's writer if its thread could not
/// start, once the wait after the last try is over. Those loops always run,
/// unlike the second screen worker, and hold no lock here. The second
/// screen's lock is only tried, so a transport holding it never holds up
/// the window; the next pass tries again.
pub fn retry_saving(shared: &SharedControl) {
    #[cfg(any(windows, test, debug_assertions))]
    retry_saving_at(shared, Instant::now());
    #[cfg(not(any(windows, test, debug_assertions)))]
    let _ = shared;
}

#[cfg(any(windows, test, debug_assertions))]
fn retry_saving_at(shared: &SharedControl, now: Instant) {
    let saver = shared
        .second_screen
        .try_lock()
        .and_then(|state| state.memory.saver());
    if let Some(saver) = saver {
        saver.retry_start(now);
    }
}

/// An immutable record of the one desktop before Enable. Windows may
/// drop the physical path during any later identification poll.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) struct BeforeEnable {
    paths: Option<Vec<crate::vdd_snapshot::ActivePath>>,
    #[cfg(windows)]
    config: Option<crate::vdd::extend::Config>,
}

/// What turning the display on needs from Windows, so tests can supply a
/// clock and a driver that attaches late or never.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) trait Driver {
    fn outputs(&self) -> Vec<OutputInfo>;
    fn active_paths(&self) -> Option<Vec<crate::vdd_snapshot::ActivePath>> {
        None
    }

    fn before_enable(&self) -> BeforeEnable {
        BeforeEnable {
            paths: self.active_paths(),
            #[cfg(windows)]
            config: None,
        }
    }

    /// Prepare the driver's settings for the connected iPad, just before the
    /// Enable: the graphics card to render on and the modes. `outputs` are
    /// the displays before it.
    fn prepare(&self, outputs: &[OutputInfo]);
    /// [`Driver::prepare`] on Windows 10, which also turns the driver's own
    /// log on when it writes the whole settings file, and sends the mark of
    /// where that log ends to the helper thread without waiting for it.
    fn prepare_windows_10(&self, outputs: &[OutputInfo]) {
        self.prepare(outputs)
    }
    /// Windows 10, once the start's result is out: read what the driver
    /// logged for it, off this thread, and log it in a line of its own.
    fn after_windows_10_start(&self, _start: std::sync::Weak<Windows10Start>) {}
    /// The bound package captured before this Enable, for Copy logs only.
    fn prepared_package(&self) -> Option<[u16; 4]> {
        None
    }
    /// How long Windows has run, for the Windows 10 start line.
    fn uptime(&self) -> Option<Duration> {
        None
    }
    fn extension(
        &self,
        _pc: &Monitor,
        _current: &[Monitor],
        _before: &BeforeEnable,
    ) -> Option<Extension<'_>> {
        None
    }
    /// None when this host could not claim the display.
    fn disable_pending(&self) -> Option<bool> {
        Some(self.disable().is_ok())
    }
    fn confirm_enable(&self) -> bool {
        true
    }
    fn note_late_start(&self) {}
    fn set_enabled(&self, enabled: bool) -> bool;
    fn disable(&self) -> Result<(), TaskFailure> {
        if self.set_enabled(false) {
            Ok(())
        } else {
            Err(TaskFailure::Unknown)
        }
    }
    /// Turn the display on. On failure, what the Enable task found wrong
    /// with the device, or why it could not say.
    /// None when the request ended before the task was submitted.
    fn enable(&self) -> Option<Result<(), EnableReport>> {
        Some(if self.set_enabled(true) {
            Ok(())
        } else {
            Err(Err("display task failed"))
        })
    }
    /// Bring a display that just attached to `wanted`, the mode asked for
    /// now, and return it as it ends up. None leaves the mode to Windows.
    /// And whether the change was undone, because the PC's own screens moved
    /// with it ([`crate::arrangement::keep_own`]). And whether Windows
    /// refused it the refresh rate.
    fn settle(&self, chosen: OutputInfo, _wanted: Option<VddMode>) -> (OutputInfo, bool, bool) {
        (chosen, false, false)
    }
    /// The attached display's size and Windows' scale of it.
    fn scales(&self, _display: &str) -> Option<((u32, u32), Scales)> {
        None
    }
    /// Ask Windows for the scale `step` of the attached display.
    fn set_scale(&self, _display: &str, _step: i32) -> bool {
        false
    }
    /// Whether Windows offers `mode` on the attached `display`.
    fn offers(&self, _display: &OutputInfo, _mode: VddMode) -> bool {
        true
    }
    /// Move the attached display to `side` of the PC's screens
    /// ([`crate::arrangement::move_to`]).
    fn move_to(&self, _side: Placement) -> Result<Vec<Screen>, NotMoved> {
        Err(NotMoved::NotExtended)
    }
    /// [`Driver::move_to`], not saved
    /// ([`crate::arrangement::move_for_now`]).
    fn move_for_now(&self, _side: Placement) -> Result<Vec<Screen>, NotMoved> {
        Err(NotMoved::NotExtended)
    }
    /// The PC's monitors with their refresh rates, read just before the
    /// Enable. `None` when Windows can't say.
    fn monitors(&self) -> Option<Vec<Monitor>> {
        None
    }
    /// The display attached: give the PC's monitors the refresh rates they
    /// had in `before` ([`crate::refresh_rates::put_back`]).
    fn keep_refresh_rates(&self, _before: &[Monitor]) {}
    /// The screens on the desktop, read just before the Enable. `None` when
    /// Windows can't say.
    fn arrangement(&self) -> Option<Vec<Screen>> {
        None
    }
    /// Windows made the display that is coming on the primary one: give the
    /// corner back to the primary display of `before`, for now, unless `go`
    /// says otherwise once Windows checked it
    /// ([`crate::arrangement::keep_primary`]).
    fn keep_primary(&self, _before: &[Screen], _go: &dyn Fn() -> bool) -> Result<bool, NotMoved> {
        Err(NotMoved::NotExtended)
    }
    /// After an Enable that worked: whether Windows put the desktop on the
    /// display alone, so it will not attach beside the PC's screens. The
    /// display guard has already tried to bring them back, unless the
    /// display took the built-in panel away.
    fn turned_on(&self) -> TurnedOn {
        TurnedOn::Beside
    }
    /// Say why the display did not appear or showed no picture, while it is
    /// still on.
    fn report(&self, _failure: Failure) {}
    /// The device's state while the attach waits. `None` when it can't be
    /// read, or a monitor may still be arriving.
    fn device(&self) -> Option<DeviceState> {
        None
    }
    fn now(&self) -> Instant;
    fn sleep(&self, duration: Duration);
}

/// How an Enable that worked left the PC's screens, for [`Driver::turned_on`].
#[cfg(any(windows, test, debug_assertions))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TurnedOn {
    /// As usual: the display can attach beside them.
    Beside,
    /// Windows put the desktop on the display alone.
    Alone,
    /// On a hybrid laptop, the display took the built-in panel away until
    /// the PC restarts (`crate::display_guard`). The desktop is on the
    /// display, and turning it off would leave the PC with no screen.
    PanelLost,
}

/// Why a second screen failed, for [`Driver::report`].
#[cfg(any(windows, test, debug_assertions))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The Enable task failed.
    Enable(EnableReport),
    /// Enabled, but no display attached in time.
    AttachTimeout,
    /// A mode change ended a start that had waited this long for the
    /// display.
    Cancelled(Duration),
    /// The display attached but showed no picture.
    Unproven(&'static str),
}

/// Whether the device has run with no monitor for [`NO_MONITOR_WAIT`],
/// read every [`DEVICE_READ_EVERY`] while the attach waits. Any other state,
/// or one that can't be read, starts the count again.
#[cfg(any(windows, test, debug_assertions))]
#[derive(Default)]
struct NoMonitorWatch {
    since: Option<Instant>,
    next_read: Option<Instant>,
}

#[cfg(any(windows, test, debug_assertions))]
impl NoMonitorWatch {
    fn gave_up(&mut self, now: Instant, read: impl FnOnce() -> Option<DeviceState>) -> bool {
        if self.next_read.is_some_and(|at| now < at) {
            return false;
        }
        self.next_read = Some(now + DEVICE_READ_EVERY);
        if read() == Some(DeviceState::NoMonitor) {
            let since = *self.since.get_or_insert(now);
            now.duration_since(since) >= NO_MONITOR_WAIT
        } else {
            self.since = None;
            false
        }
    }
}

/// However [`attach`] ends, its claim ends with it: a start that did not
/// finish leaves the status for the next tick to claim again. A size picked
/// while the claim held (see [`settle_again`]) is handed on in the same
/// step: read under the lock that ends the claim, and settled once the
/// display streams.
#[cfg(any(windows, test, debug_assertions))]
struct AttachExit<'a>(&'a SharedControl);

#[cfg(any(windows, test, debug_assertions))]
impl Drop for AttachExit<'_> {
    fn drop(&mut self) {
        let shared = self.0;
        let asked = {
            let mut status = shared.vdd_status.lock();
            if *status == VddStatus::Attaching {
                *status = VddStatus::WaitingForClient;
            }
            let mut state = shared.second_screen.lock();
            state.attaching = false;
            state.settle_asked
        };
        // Not streaming (a failed or cancelled start): the next start's
        // settle reads the choice.
        if asked && streaming_on_it(shared) {
            queue_settle(shared);
        }
    }
}

/// Require a one-to-one map of active desktop paths to DXGI outputs. A clone
/// can share a source name or use distinct sources at the same position.
#[cfg(any(windows, test, debug_assertions))]
fn identified_output(
    outputs: &[OutputInfo],
    paths: &[crate::vdd_snapshot::ActivePath],
) -> Option<OutputInfo> {
    if paths.len() < 2 || paths.len() != outputs.len() {
        return None;
    }
    let mut positions = std::collections::HashSet::new();
    let mut chosen = None;
    for path in paths {
        let mut matches = outputs
            .iter()
            .filter(|o| o.device_name.eq_ignore_ascii_case(&path.source));
        let output = matches.next()?;
        if matches.next().is_some()
            || (output.left, output.top) != path.position
            || !positions.insert(path.position)
        {
            return None;
        }
        if path.virtual_display {
            if output.is_primary || chosen.is_some() {
                return None;
            }
            chosen = Some(output);
        }
    }
    chosen.cloned()
}

/// The display recorded as ours, `name`, among `outputs`: only on the
/// virtual display's own active path, one to one with the outputs and no
/// copy. Windows may have given the name to a PC's monitor since.
#[cfg(any(windows, test, debug_assertions))]
fn own_output(driver: &impl Driver, outputs: &[OutputInfo], name: &str) -> Option<OutputInfo> {
    identified_output(outputs, &driver.active_paths()?).filter(|output| output.device_name == name)
}

/// The active paths a fake driver's `outputs` stand for, each at its
/// output's corner: the output named "virtual" is the virtual display's.
#[cfg(any(test, debug_assertions))]
pub(crate) fn fake_paths(outputs: &[OutputInfo]) -> Vec<crate::vdd_snapshot::ActivePath> {
    outputs
        .iter()
        .map(|o| crate::vdd_snapshot::ActivePath {
            source: o.device_name.to_ascii_uppercase(),
            virtual_display: o.device_name == "virtual",
            position: (o.left, o.top),
        })
        .collect()
}

/// Whether Windows put the desktop's corner, which makes the primary
/// display, on the virtual display's one path.
#[cfg(any(windows, test, debug_assertions))]
fn virtual_made_primary(paths: &[crate::vdd_snapshot::ActivePath]) -> bool {
    let mut virtual_paths = paths.iter().filter(|path| path.virtual_display);
    virtual_paths
        .next()
        .is_some_and(|path| path.position == (0, 0))
        && virtual_paths.next().is_none()
}

/// The display coming on was made the primary one, by Windows as the
/// Enable added it: `before`, the screens read before the Enable, get
/// their primary display back, once, while `go` says so. Nothing changes
/// while the screens are not yet those with the display beside them; after
/// a change that didn't hold, or one Windows refused, nothing more is
/// tried, and the wait ends as for a display that did not attach, with the
/// display turned off. Whether the screens moved.
#[cfg(any(windows, test, debug_assertions))]
fn keep_pc_primary(
    shared: &SharedControl,
    driver: &impl Driver,
    before: &mut Option<Vec<Screen>>,
    go: &dyn Fn() -> bool,
) -> bool {
    let Some(screens) = before.as_deref() else {
        return false;
    };
    let result = driver.keep_primary(screens, go);
    // OtherScreens here means Apply succeeded, but the readback could
    // not verify it. A later poll can still find the new arrangement.
    if matches!(result, Ok(true) | Err(NotMoved::OtherScreens)) {
        shared.second_screen.lock().temporary_primary = true;
    }
    match result {
        Ok(true) => {
            info!(
                "Windows made the second screen the main display as it came on — the PC's \
                 main display is the main one again, every screen as it was beside the others"
            );
            *before = None;
            return true;
        }
        Ok(false) | Err(NotMoved::NotExtended) => {}
        Err(error) => {
            warn!(
                ?error,
                "Windows made the second screen the main display as it came on, and the PC's \
                 main display could not be made the main one again — leaving the screens as \
                 they are"
            );
            *before = None;
        }
    }
    false
}

// A validated request is applied at most once, while the same viewer
// still wants the screen. None if no write succeeded. After a temporary
// write the result says whether the first read already confirmed it.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) type Extension<'a> = Box<dyn FnOnce(&dyn Fn() -> bool) -> Option<bool> + 'a>;

// Even a single layout query can delay a screen that's waking up. Give
// Windows the first ten seconds, and keep polling throughout the check.
#[cfg(any(windows, test, debug_assertions))]
const EXTEND_AFTER: Duration = Duration::from_secs(10);

#[cfg(any(windows, test, debug_assertions))]
fn extend_if_stuck(
    shared: &SharedControl,
    driver: &impl Driver,
    session: u32,
    pc: &Monitor,
    before: &BeforeEnable,
    mut still_waiting: impl FnMut() -> bool,
) -> Option<OutputInfo> {
    let selected = || {
        let viewer = shared.session.lock().session_id();
        let secure = *shared.capture_block.lock()
            == Some(crate::capture::recovery::CaptureBlock::SecureDesktop);
        viewer == Some(session)
            && shared.client_heard()
            && shared.second_screen_chosen()
            && !quitting(shared)
            && !ending_queued(shared)
            && !secure
            && !shared.second_screen.lock().desktop_away()
    };
    let current = loop {
        if !selected() {
            return None;
        }
        let current = driver.monitors()?;
        if current.as_slice() != std::slice::from_ref(pc) {
            break current;
        }
        // The monitor itself can arrive late.
        if !still_waiting() {
            return None;
        }
    };
    let alone = matches!(current.as_slice(), [m] if m.ipad && m.place == (0, 0));
    let pair = current.len() == 2
        && current.iter().any(|m| m.ipad && m.place == (0, 0))
        && current.iter().any(|m| {
            !m.ipad && m.id.eq_ignore_ascii_case(&pc.id) && m.size == pc.size && m.hz == pc.hz
        });
    if !(pair || alone) {
        return None;
    }
    let apply = driver.extension(pc, &current, before)?;
    // Give Windows time to finish restoring the desktop. A change during
    // this check ends the attempt, even if the copy comes back.
    let stable = driver.now() + Duration::from_secs(3);
    while driver.now() < stable {
        if !still_waiting() || !selected() || driver.monitors()? != current {
            return None;
        }
    }
    if !selected() {
        return None;
    }
    let confirmed = apply(&selected)?;
    // The write was temporary, even when the first readback was too
    // early to confirm the new layout. Let later polls identify it.
    shared.second_screen.lock().temporary_primary = true;
    if !confirmed {
        return None;
    }
    // A new desktop can reuse the PC's old name. Take it immediately
    // only if the paths identify it. If DXGI lags, the ordinary poll
    // still has the rest of the original wait.
    let output = driver
        .active_paths()
        .and_then(|paths| identified_output(&driver.outputs(), &paths));
    if output.is_none() {
        // Don't immediately reuse the same, possibly retiring, DXGI name.
        // Resume the ordinary wait on the next poll.
        driver.sleep(super::VDD_POLL_INTERVAL);
    }
    output.filter(|_| selected())
}

#[cfg(any(windows, test, debug_assertions))]
fn attachment_wanted(shared: &SharedControl) -> bool {
    shared.second_screen_chosen() && !quitting(shared) && !ending_queued(shared)
}

/// Turn the display on, wait for it to attach, and record the result. A
/// viewer leaving does not cancel it. Stop, a mode change or quitting does.
/// Capture keeps mirroring throughout.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn attach(shared: &SharedControl, driver: &impl Driver, timeout: Duration) {
    let _exit = AttachExit(shared);
    let selected = || attachment_wanted(shared);
    if !selected() {
        return;
    }
    let outputs = listed(shared, driver);
    let cleanup = shared.vdd_worker.queue.lock().cleanup;
    let owned = shared.vdd_output.lock().clone();
    let fresh = owned.is_none() && cleanup.is_none();
    // A finished task cannot remove the monitor later.
    let retained = owned.and_then(|name| match cleanup {
        None | Some(TaskFailure::Rejected) => own_output(driver, &outputs, &name),
        Some(TaskFailure::Unknown) => None,
    });
    if let Some(output) = retained {
        // It has the modes written for the iPad it was turned on for.
        let reuse = reuse(shared, driver, &output);
        // A failure recorded since this start was claimed: its fallback
        // runs next and turns the display off. For a restart, the old
        // display's proof is not judged while it is off.
        let restart = reuse == Reuse::Restart;
        if !claim_start(shared, |state| {
            if restart {
                state.forget_proof();
            }
        }) {
            return;
        }
        shared.vdd_worker.queue.lock().clear_cleanup();
        match reuse {
            Reuse::Keep => {
                info!(device = %output.device_name, "Virtual display still attached — capturing it");
                stand_for_another(shared, driver);
                live_since(shared, &output);
                note_attached(shared, output.device_name);
                return;
            }
            Reuse::Settle => {
                info!(
                    device = %output.device_name,
                    "Virtual display still attached — setting this iPad's mode and capturing it"
                );
                // This settle reads the saved choice: a pick before it is in.
                shared.second_screen.lock().settle_asked = false;
                let settled = settle_display(shared, driver, output);
                note_settled(shared, driver, &settled);
                let output = settled.output;
                stand_as_before(shared, driver);
                live_since(shared, &output);
                if !note_attached_if_selected(shared, output.device_name.clone())
                    && !quitting(shared)
                {
                    // Another mode was chosen while the mode was set.
                    disable(shared, driver);
                }
                return;
            }
            Reuse::Restart => {
                info!(
                    device = %output.device_name,
                    "Virtual display still attached with another iPad's modes — turning it off \
                     and on for this one"
                );
                disable(shared, driver);
            }
        }
    }
    // A fresh Enable lets Task Scheduler finish any earlier Disable first.
    let pending = shared.vdd_worker.queue.lock().cleanup.is_some();
    if !wait_for_toggle_gap(shared, driver, &selected, pending) {
        return;
    }
    if !shared.client_connected() {
        info!("The iPad left before the virtual display could start");
        // This attach may have interrupted a release retry. Run it after
        // AttachExit drops this claim so the worker can turn the display off.
        if needs_release(shared) {
            send(shared, Command::Release);
        }
        return;
    }
    let stopped_at = driver.now();
    while !shared.running.load(std::sync::atomic::Ordering::SeqCst) {
        if !selected() || driver.now().duration_since(stopped_at) >= STOPPED_WAIT {
            info!("The stream stopped before the virtual display was turned on — leaving it off");
            return;
        }
        driver.sleep(WAIT_STEP);
    }
    let outputs = listed(shared, driver);
    let identify = |outputs: &[OutputInfo]| {
        driver
            .active_paths()
            .and_then(|paths| identified_output(outputs, &paths))
    };
    let before = driver.before_enable();
    let was_on = before
        .paths
        .as_deref()
        .and_then(|paths| identified_output(&outputs, paths))
        .is_some();
    // Windows 10 with the driver, read with the claim: its own log, and its
    // lines once the start is done. Windows 11 and the tester's override as
    // before.
    let mut on_windows_10 = false;
    if !selected()
        || !claim_start(shared, |state| {
            on_windows_10 = state.windows == Windows::Tried
        })
    {
        return;
    }
    if on_windows_10 {
        // A slow read of the previous attempt could see the next Enable's
        // log. Retire that read before even preparing the driver's settings.
        shared.vdd_worker.windows_10_start.lock().take();
        driver.prepare_windows_10(&outputs);
    } else {
        driver.prepare(&outputs);
    }
    // Writing the driver's settings can outlast a Stop or a mode
    // change. Avoid enabling a display just to turn it off again.
    if !selected() {
        return;
    }
    // After "kept your desktop off it" the user switches Windows to Extend
    // while this attempt waits, so give them time to.
    let timeout = match shared.vdd_problem.lock().take() {
        Some(VddProblem::NotExtended) => timeout.max(EXTEND_TIMEOUT),
        _ => timeout,
    };
    // On already, it has changed them.
    let monitors = (!was_on).then(|| driver.monitors()).flatten();
    // The PC's own screens, should Windows make the display the primary one.
    let arrangement = (!was_on).then(|| driver.arrangement()).flatten();
    let session = shared.session.lock().session_id();
    let Some(enabled) = enable(shared, driver, selected) else {
        info!("The request ended before Enable — leaving the virtual display off");
        return;
    };
    let first = session.filter(|&id| {
        let previous = shared.vdd_worker.queue.lock().started_session.replace(id);
        fresh && previous != Some(id)
    });
    if on_windows_10 {
        shared
            .vdd_worker
            .windows_10_enables
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    if let Err(report) = enabled {
        warn!(
            second_screen_fallback = "enable_failed",
            reason = crate::vdd::enable_failure_reason(report),
            device = %report.map_or_else(|_| "unknown".to_string(), |device| device.to_string()),
            "Virtual display could not be enabled — capturing the primary display instead"
        );
        driver.report(Failure::Enable(report));
        // The task enabled a device that cannot show a display.
        if report.is_ok_and(|device| device != DeviceState::Missing) {
            disable(shared, driver);
        }
        let windows_10 = windows_10_hold_applies(shared);
        let problem = *shared.vdd_problem.lock();
        let now = driver.now();
        let late = session.filter(|_| crate::vdd::enable_may_finish(report));
        let away = away_now(shared);
        let mut status = shared.vdd_status.lock();
        *status = VddStatus::TaskFailed;
        let mut state = shared.second_screen.lock();
        state.failure = Some("enable_failed");
        // A device that says what is wrong, or missing tasks, need more than
        // the desktop back. An Enable that can still finish is waited for.
        if away
            && late.is_none()
            && report.is_err()
            && crate::vdd::enable_failure_reason(report) != "task_missing"
        {
            state.retry_when_back = Some(now);
        }
        if windows_10 {
            state.windows_10_failed("enable_failed", problem, now);
        }
        drop((state, status));
        if on_windows_10 {
            windows_10_start_done(shared, driver, "enable_failed", Duration::ZERO);
        }
        if let Some(session) = late {
            shared.vdd_worker.queue.lock().late = Some(LateEnable {
                session,
                confirmed: false,
                away,
                next: now + DEVICE_READ_EVERY,
                until: now + Duration::from_secs(120),
            });
        }
        return;
    }
    let waiting_since = driver.now();
    // No wait for a display that can't attach.
    let turned_on = driver.turned_on();
    let confirm = || {
        if !was_on {
            return None;
        }
        // Windows can reassign a GDI name during Enable. Only this fresh
        // pairing of its target with a capture output can supply the name.
        let output = selected()
            .then(|| listed(shared, driver))
            .filter(|_| selected())
            .and_then(|outputs| identify(&outputs));
        if !selected() || !claim_start(shared, |_| {}) {
            Some(AttachResult::Cancelled)
        } else {
            output.map(AttachResult::Attached)
        }
    };
    let candidate = match (first, monitors.as_deref()) {
        (Some(id), Some([pc])) if !pc.ipad && !pc.id.is_empty() && pc.place == (0, 0) => {
            Some((id, pc))
        }
        _ => None,
    };
    let mut preserve_layout = false;
    // The guard has already tried Extend and the saved layout. A second
    // synchronous change can outlast the pause before Disable.
    let result = if turned_on != TurnedOn::Beside {
        AttachResult::TimedOut
    } else if let Some(result) = confirm() {
        result
    } else {
        let mut watch = NoMonitorWatch::default();
        let mut primary_before = arrangement;
        // Only the virtual display's own path, extended beside the PC's
        // screens and paired with one capture output: Windows may give a
        // PC's monitor a new name as the display comes on.
        let look = || {
            let outputs = listed(shared, driver);
            let paths = driver.active_paths();
            let found = paths
                .as_deref()
                .and_then(|paths| identified_output(&outputs, paths));
            (found, paths)
        };
        let mut check_paths = || {
            if !selected() {
                return None;
            }
            let (mut found, paths) = look();
            if found.is_none()
                && paths.as_deref().is_some_and(virtual_made_primary)
                && selected()
                && keep_pc_primary(shared, driver, &mut primary_before, &selected)
            {
                // The move can happen at the attach deadline. Allow DXGI
                // one bounded interval to catch up with DisplayConfig.
                let until = driver.now() + Duration::from_secs(3);
                while selected() {
                    found = look().0;
                    if found.is_some() || driver.now() >= until {
                        break;
                    }
                    driver.sleep(super::VDD_POLL_INTERVAL);
                }
            }
            selected().then_some(found)
        };
        let deadline = driver.now() + timeout;
        let mut poll = |until: Instant| {
            let result = wait_for_virtual_output(
                until.min(deadline).saturating_duration_since(driver.now()),
                &mut check_paths,
                || driver.now(),
                |duration| driver.sleep(duration),
                || watch.gave_up(driver.now(), || driver.device()),
            );
            // A slow read can exhaust every short poll before it checks the device.
            if matches!(result, AttachResult::TimedOut)
                && driver.now() < deadline
                && watch.gave_up(driver.now(), || driver.device())
            {
                AttachResult::NoMonitor
            } else {
                result
            }
        };
        let check_at = candidate.map_or(deadline, |_| waiting_since + EXTEND_AFTER);
        let mut result = poll(check_at);
        if let Some((id, pc)) = candidate
            .filter(|_| matches!(result, AttachResult::TimedOut) && driver.now() < deadline)
        {
            // A slow layout read can use up the whole interval. Poll
            // immediately then, so Windows can finish the start itself.
            let mut last_poll = driver.now();
            let still_waiting = || {
                let next = last_poll + super::VDD_POLL_INTERVAL;
                if let Some(wait) = next.checked_duration_since(driver.now()) {
                    driver.sleep(wait);
                }
                result = poll(next + 2 * super::VDD_POLL_INTERVAL);
                last_poll = driver.now();
                matches!(result, AttachResult::TimedOut) && driver.now() < deadline
            };
            if let Some(extended) = extend_if_stuck(shared, driver, id, pc, &before, still_waiting)
            {
                preserve_layout = true;
                result = AttachResult::Attached(extended);
            } else if matches!(result, AttachResult::TimedOut) && driver.now() < deadline {
                // The layout may have changed during the check, or Windows
                // declined Extend. Keep waiting on the original deadline.
                preserve_layout = true;
                result = poll(deadline);
            }
        }
        result
    };
    #[cfg(windows)]
    let result = match result {
        AttachResult::Attached(_) if super::simulated_attach_timeout() => AttachResult::TimedOut,
        result => result,
    };
    // The outcome for the Windows 10 lines, logged once it is out.
    let windows_10 = on_windows_10.then(|| {
        let outcome = match (&result, turned_on) {
            (AttachResult::Attached(_), _) => "attached",
            (AttachResult::Cancelled, _) => "cancelled",
            (AttachResult::NoMonitor, _) => "no_monitor",
            (AttachResult::TimedOut, TurnedOn::PanelLost) => "panel_lost",
            (AttachResult::TimedOut, TurnedOn::Alone) => "vdd_only",
            (AttachResult::TimedOut, TurnedOn::Beside) => "timed_out",
        };
        (outcome, driver.now().duration_since(waiting_since))
    });
    match result {
        AttachResult::Cancelled if quitting(shared) => {
            info!("Quitting while the virtual display started — the quit turns it off");
        }
        AttachResult::Cancelled => {
            // A stop or mode change interrupted the start before the
            // display was recorded as ours. The queued release can't see it.
            info!("Virtual display start cancelled — turning it off");
            let waited = driver.now().duration_since(waiting_since);
            if super::snapshot_cancelled_attach(waited, &shared.vdd_worker.cancelled_snapshot) {
                driver.report(Failure::Cancelled(waited));
            }
            disable(shared, driver);
        }
        AttachResult::Attached(chosen) => {
            let chosen = size_attached(shared, driver, chosen);
            if !preserve_layout {
                stand_as_before(shared, driver);
                if let Some(monitors) = monitors.filter(|_| selected()) {
                    driver.keep_refresh_rates(&monitors);
                }
            }
            let (device, width, height) = (chosen.device_name.clone(), chosen.width, chosen.height);
            live_since(shared, &chosen);
            if note_attached_if_selected(shared, chosen.device_name.clone()) {
                info!(
                    %device,
                    width, height, "Virtual display attached — capturing it"
                );
            } else if quitting(shared) {
                info!("Quitting while the virtual display started — the quit turns it off");
            } else {
                // Nothing records it as ours, so no capture generation turns
                // it off: this does, after the gap, as for a cancelled start.
                info!("Display mode changed while the virtual display's mode was set — turning it off");
                disable(shared, driver);
            }
        }
        AttachResult::TimedOut if turned_on == TurnedOn::PanelLost => {
            warn!(
                second_screen_fallback = "panel_lost",
                "The laptop's built-in screen went dark when the virtual display turned on — \
                 leaving the display on and mirroring it, so the iPad shows the desktop"
            );
            driver.report(Failure::AttachTimeout);
            // No turn off: it would leave Windows with no screen at all.
            let now = driver.now();
            let mut status = shared.vdd_status.lock();
            *status = VddStatus::Failed;
            let mut state = shared.second_screen.lock();
            state.failure = Some(PANEL_LOST);
            state.panel_lost_this_run = true;
            state.remember_panel_lost(now);
        }
        ended @ (AttachResult::TimedOut | AttachResult::NoMonitor) => {
            if matches!(ended, AttachResult::NoMonitor) {
                warn!(
                    second_screen_fallback = "attach_timeout",
                    vdd_device = "no_monitor",
                    waited_ms = driver.now().duration_since(waiting_since).as_millis() as u64,
                    "Windows added no monitor for the running virtual display — capturing the \
                     primary display instead"
                );
            } else if turned_on == TurnedOn::Alone {
                warn!(
                    second_screen_fallback = "vdd_only",
                    "Windows put the desktop on the virtual display alone — capturing the \
                     primary display instead"
                );
            } else {
                warn!(
                    second_screen_fallback = "attach_timeout",
                    timeout_ms = timeout.as_millis() as u64,
                    "Virtual display did not attach in time — capturing the primary display instead"
                );
            }
            driver.report(Failure::AttachTimeout);
            // Enable succeeded but nothing attached: turn it back off so no
            // half-enabled device lingers as a phantom monitor.
            disable(shared, driver);
            let blocked = mirror_blocked_now(shared, |_, _| true);
            let copied_problem = *shared.vdd_problem.lock();
            let copied = copied_problem == Some(VddProblem::NotExtended);
            let now = driver.now();
            let mut status = shared.vdd_status.lock();
            *status = VddStatus::Failed;
            let mut state = shared.second_screen.lock();
            // Alone too: the same notice and wait, in a record every
            // version reads.
            state.failure = Some("attach_timeout");
            state.remember("attach_timeout", now, false, blocked);
            // The mirror shows nothing: the next connection tries again.
            if !blocked {
                state.windows_10_failed("attach_timeout", copied_problem, now);
            }
            if blocked && copied {
                info!(
                    retry_in_s = BLOCKED_EXTEND_RETRY.as_secs(),
                    "Windows kept the desktop off the second screen while it won't let \
                     EternalMonitor mirror the screen either — the next connection tries the \
                     second screen again after the wait"
                );
                state.blocked_retry_at = Some(now + BLOCKED_EXTEND_RETRY);
            }
        }
    }
    if let Some((outcome, waited)) = windows_10 {
        windows_10_start_done(shared, driver, outcome, waited);
    }
}

/// Whether the user's desktop is away, or capture says a secure screen
/// holds it.
#[cfg(any(windows, test, debug_assertions))]
fn away_now(shared: &SharedControl) -> bool {
    let secure =
        *shared.capture_block.lock() == Some(crate::capture::recovery::CaptureBlock::SecureDesktop);
    secure || shared.second_screen.lock().desktop_away()
}

/// The wait for a late Enable is over with no display. If the PC was locked
/// or its displays were off meanwhile, that may be why: try the second screen
/// once more when the desktop is back, as for any other failure while it was
/// away. A new start that fails with the desktop there is not tried again.
#[cfg(any(windows, test, debug_assertions))]
fn end_late(shared: &SharedControl, late: &LateEnable, now: Instant) {
    if !late.away || !shared.second_screen_chosen() || quitting(shared) || ending_queued(shared) {
        return;
    }
    let status = shared.vdd_status.lock();
    if *status == VddStatus::TaskFailed {
        shared.second_screen.lock().retry_when_back = Some(now);
    }
}

// Only the failed Enable can still add this screen. Leave the mirror alone
// until both Windows and DXGI identify it for the original viewer.
#[cfg(any(windows, test, debug_assertions))]
fn check_late(shared: &SharedControl, driver: &impl Driver) {
    let Some(mut late) = shared.vdd_worker.queue.lock().late.take() else {
        return;
    };
    let selected = || {
        let session = shared.session.lock().session_id();
        session == Some(late.session)
            && shared.second_screen_chosen()
            && !quitting(shared)
            && !ending_queued(shared)
    };
    let waiting = || {
        selected()
            && *shared.vdd_status.lock() == VddStatus::TaskFailed
            && driver.now() < late.until
    };
    late.away = late.away || away_now(shared);
    if !waiting() {
        end_late(shared, &late, driver.now());
        return;
    }
    // A brief hold pauses adoption without losing the original deadline.
    let available = || shared.client_heard() && !away_now(shared);
    // The task and the monitor can arrive in either order. Remember the
    // gate's one confirmation while waiting for DXGI to see the monitor.
    late.confirmed = late.confirmed || driver.confirm_enable();
    let found = (late.confirmed && waiting() && available())
        .then(|| driver.active_paths())
        .flatten()
        .and_then(|paths| identified_output(&driver.outputs(), &paths));
    let Some(output) = found.filter(|_| available()) else {
        late.next = driver.now() + DEVICE_READ_EVERY;
        shared.vdd_worker.queue.lock().late = Some(late);
        return;
    };
    if !waiting() {
        end_late(shared, &late, driver.now());
        return;
    }
    {
        let mut status = shared.vdd_status.lock();
        if *status != VddStatus::TaskFailed {
            return;
        }
        let mut state = shared.second_screen.lock();
        *status = VddStatus::Attaching;
        state.attaching = true;
        state.failure = None;
        if matches!(state.windows, Windows::Failed(_)) {
            state.windows = Windows::Tried;
        }
        state.pending_enable = false;
        state.note_toggle(driver.now());
    }
    let _exit = AttachExit(shared);
    *shared.vdd_output.lock() = None;
    shared.vdd_worker.queue.lock().clear_cleanup();
    driver.note_late_start();
    // During the fallback the viewer may have changed the PC layout or rates.
    let chosen = size_attached(shared, driver, output);
    if selected()
        && shared.client_heard()
        && note_attached_if_selected(shared, chosen.device_name.clone())
    {
        live_since(shared, &chosen);
    } else if !quitting(shared) {
        // Losing this viewer during sizing must not start a new Enable.
        {
            let mut status = shared.vdd_status.lock();
            if *status == VddStatus::Attaching {
                *status = VddStatus::TaskFailed;
                shared.second_screen.lock().failure = Some("enable_failed");
            }
        }
        shared.vdd_worker.queue.lock().cleanup = Some(TaskFailure::Unknown);
        if !ending_queued(shared) {
            send(shared, Command::ReleasePending);
        }
    }
}

#[cfg(any(windows, test, debug_assertions))]
fn size_attached(shared: &SharedControl, driver: &impl Driver, chosen: OutputInfo) -> OutputInfo {
    // This settle reads the saved choice, including a pick while the display came up.
    shared.second_screen.lock().settle_asked = false;
    let settled = settle_display(shared, driver, chosen);
    note_settled(shared, driver, &settled);
    settled.output
}

/// A second screen start on Windows 10 is done, its result out as on
/// 0.3.6: one line for it, how it ended (`win10_start`), the wait for a
/// monitor after the Enable, how long Windows had run and this app run's
/// Enables on Windows 10; then the driver's log is read for it off this
/// thread ([`Driver::after_windows_10_start`]). Diagnostics only.
#[cfg(any(windows, test, debug_assertions))]
fn windows_10_start_done(
    shared: &SharedControl,
    driver: &impl Driver,
    outcome: &'static str,
    waited: Duration,
) {
    let uptime = driver
        .uptime()
        .map_or("none".to_string(), |uptime| uptime.as_secs().to_string());
    let enables = shared
        .vdd_worker
        .windows_10_enables
        .load(std::sync::atomic::Ordering::Relaxed);
    info!(
        "Second screen start before Windows 11: win10_start={outcome} win10_waited_ms={} \
         win10_uptime_s={uptime} win10_enables={enables}",
        waited.as_millis() as u64
    );
    let start = std::sync::Arc::new(Windows10Start {
        outcome,
        waited,
        enables,
        package: driver.prepared_package(),
        log: std::sync::OnceLock::new(),
    });
    let pending = std::sync::Arc::downgrade(&start);
    *shared.vdd_worker.windows_10_start.lock() = Some(start);
    driver.after_windows_10_start(pending);
}

/// Only fixed fields from the current process. No raw driver lines or paths.
pub(crate) struct Windows10Start {
    outcome: &'static str,
    waited: Duration,
    enables: u32,
    package: Option<[u16; 4]>,
    log: std::sync::OnceLock<crate::vdd_driver_log::DriverLog>,
}

/// Put the two relevant lines together for Copy logs. Looking at the
/// latest result never starts a disk read or waits for a driver.
pub(crate) fn windows_10_for_copy(shared: &SharedControl) -> Option<String> {
    let latest = shared.vdd_worker.windows_10_start.lock();
    let start = latest.as_ref()?;
    let fields = start.log.get().map_or_else(
        || "vdd_log=pending".to_owned(),
        crate::vdd_driver_log::DriverLog::fields,
    );
    let package = match start.package {
        Some([a, b, c, d]) => format!("{a}.{b}.{c}.{d}"),
        None => "unknown".to_owned(),
    };
    Some(format!(
        "win10_start={} win10_waited_ms={} win10_package={package} win10_enables={}\n{fields}",
        start.outcome,
        start.waited.as_millis(),
        start.enables
    ))
}

/// The driver's log for a Windows 10 start, in a line of its own.
#[cfg(any(windows, test))]
fn log_windows_10_driver_log(
    start: &std::sync::Weak<Windows10Start>,
    log: crate::vdd_driver_log::DriverLog,
) {
    // Upgrade only *after* reading. A new attempt discards the old result,
    // even if the same failure and the same log file occur twice in a row.
    let Some(start) = start.upgrade() else { return };
    if start.log.set(log).is_err() {
        return;
    }
    let outcome = start.outcome;
    info!(
        "Second screen driver log before Windows 11: win10_start={outcome} {}",
        log.fields()
    );
}

/// A size was picked in the app, or the screen turned: the thread that turns
/// the second screen on brings the display attached now to that
/// ([`Command::Settle`]). Not while it fails, falls back, is released or is
/// still coming up: a start in progress takes the request when it is done.
/// The request and the start's claim are read under one lock, as
/// [`AttachExit`] reads them: a click before the claim ends is handed on by
/// the start, one after it is queued here, so exactly one side queues it.
pub(crate) fn settle_again(shared: &SharedControl) {
    let starting = {
        let mut state = shared.second_screen.lock();
        state.settle_asked = true;
        state.attaching
    };
    if !starting && streaming_on_it(shared) {
        queue_settle(shared);
    }
}

/// The second screen comes a few seconds later, so that Windows doesn't add
/// and remove it in quick succession.
pub(crate) fn waits_on_purpose(shared: &SharedControl) -> bool {
    shared
        .vdd_worker
        .waits
        .load(std::sync::atomic::Ordering::SeqCst)
}

/// What [`settle_again`] asked for is still to come. Once it isn't, the
/// second screen stands as it will: Windows may have refused the change.
pub(crate) fn settling(shared: &SharedControl) -> bool {
    let state = shared.second_screen.lock();
    state.settle_asked || state.working
}

/// The second screen is attached, this host's, streaming for the iPad
/// connected now, and no start, failure, fallback or release is under way.
fn streaming_on_it(shared: &SharedControl) -> bool {
    let quitting = shared.vdd_worker.queue.lock().quitting;
    let state = shared.second_screen.lock();
    let calm = state.failure.is_none() && !state.release_requested && !state.attaching;
    drop(state);
    calm && !quitting
        && shared.second_screen_chosen()
        && shared.vdd_output.lock().is_some()
        && *shared.vdd_status.lock() == VddStatus::Active
        && shared.client_connected()
}

/// Debug builds only: the home page's tests have the second screen up for
/// the connected iPad without Windows.
#[cfg(any(test, debug_assertions))]
#[doc(hidden)]
pub fn set_test_second_screen(shared: &SharedControl) {
    *shared.vdd_output.lock() = Some("DISPLAY9".into());
    *shared.vdd_status.lock() = VddStatus::Active;
}

/// Whether this is Windows 10, where Second screen works on some PCs.
pub(crate) fn on_windows_10(shared: &SharedControl) -> bool {
    shared.second_screen.lock().windows != Windows::Supported
}

/// The iPad whose second screen is up and streaming, by the id it sent.
pub(crate) fn ipad_on_it(shared: &SharedControl) -> Option<u64> {
    if !streaming_on_it(shared) {
        return None;
    }
    let session = shared.session.lock();
    session.client_info().map(|info| info.device_id)
}

/// The user put the iPad on `side` of the PC's screens, while its second
/// screen is up. Returns at once; the worker moves the screen.
pub(crate) fn put_ipad(shared: &SharedControl, side: impl Into<Placement>) {
    if let Some(ipad) = ipad_on_it(shared) {
        shared.desk.ask_for(Some(ipad), side.into());
        send(shared, Command::Arrange);
    }
}

/// [`Command::Arrange`]: the last side asked for. A failed move leaves the
/// screens as they were, and the home page says so.
#[cfg(any(windows, test, debug_assertions))]
fn arrange(shared: &SharedControl, driver: &impl Driver) {
    let ipad = ipad_on_it(shared);
    let Some(side) = shared.desk.pending(ipad) else {
        return;
    };
    let result = match ipad {
        Some(_) if shared.second_screen.lock().temporary_primary => driver.move_for_now(side),
        Some(_) => driver.move_to(side),
        None => Err(NotMoved::NotExtended),
    };
    match &result {
        Ok(_) => info!(?side, "Moved the second screen beside the PC's screens"),
        Err(error) => warn!(?side, ?error, "Could not move the second screen"),
    }
    // Gone meanwhile, it can't have moved.
    let still_there = ipad.filter(|_| result.is_ok() || ipad_on_it(shared).is_some());
    shared.desk.done(still_there, side, &result);
}

/// The display came up for the connected iPad: put it on the side the user
/// gave that iPad, if they ever moved it. Otherwise it stays where Windows
/// has it. Saved with `keep`; not while the screens stand as they do for
/// now only, which saving would keep.
#[cfg(any(windows, test, debug_assertions))]
fn stand_as_before(shared: &SharedControl, driver: &impl Driver) {
    let Some(side) = connected_ipad(shared).and_then(|ipad| shared.desk.remembered(ipad)) else {
        return;
    };
    let keep = !shared.second_screen.lock().temporary_primary;
    let moved = if keep {
        driver.move_to(side)
    } else {
        driver.move_for_now(side)
    };
    if let Err(error) = moved {
        warn!(
            ?side,
            ?error,
            "Could not put the second screen back on its side"
        );
    }
}

/// As [`stand_as_before`] for a display kept from before, once for each iPad
/// that takes it over.
#[cfg(any(windows, test, debug_assertions))]
fn stand_for_another(shared: &SharedControl, driver: &impl Driver) {
    if connected_ipad(shared).is_some_and(|ipad| !shared.desk.placed_for(ipad)) {
        stand_as_before(shared, driver);
    }
}

#[cfg(any(windows, test, debug_assertions))]
fn connected_ipad(shared: &SharedControl) -> Option<u64> {
    let session = shared.session.lock();
    session.client_info().map(|info| info.device_id)
}

/// What to do with the attached display `output` for the iPad connected now
/// ([`super::reuse_vdd`]). A turn also needs Windows to offer the size that
/// way up: a driver still running from before this version's list was
/// written has one way only, and reads the new list when it is turned on.
#[cfg(any(windows, test, debug_assertions))]
fn reuse(shared: &SharedControl, driver: &impl Driver, output: &OutputInfo) -> Reuse {
    let reuse = super::reuse_vdd(shared);
    let upright = output.height > output.width;
    let turn = super::wanted_vdd(shared).filter(|mode| mode.upright() != upright);
    match turn {
        Some(mode) if reuse == Reuse::Settle && !driver.offers(output, mode) => Reuse::Restart,
        _ => reuse,
    }
}

/// [`Command::Settle`]: bring the attached display to the saved choice, the
/// way up picked. It does not touch the stream: a display at the wanted size
/// is left as it is, and a size change is followed by capture as one made in
/// Windows' settings is. Only a size the driver hasn't loaded turns the
/// display off and on.
#[cfg(any(windows, test, debug_assertions))]
fn settle_attached(shared: &SharedControl, driver: &impl Driver, attach_timeout: Duration) {
    // A start claimed meanwhile takes the request when it is done.
    if !streaming_on_it(shared) || !shared.second_screen.lock().settle_asked {
        return;
    }
    let owned = shared.vdd_output.lock().clone();
    let Some(output) = owned.and_then(|name| own_output(driver, &listed(shared, driver), &name))
    else {
        return;
    };
    // Modes left to the driver: nothing to set, the request waits.
    if super::wanted_vdd(shared).is_none() {
        return;
    }
    if reuse(shared, driver, &output) == Reuse::Restart {
        return start_again(shared, driver, attach_timeout);
    }
    // Still streaming as when it was queued, and the request taken, in one
    // step; then the saved choice is read, so a pick before is in.
    let mut again = false;
    if !claim_streaming(shared, |_, state| {
        again = state.refused.is_some();
        std::mem::take(&mut state.settle_asked)
    }) {
        return;
    }
    let Some(mode) = super::wanted_vdd(shared) else {
        return;
    };
    let before = (output.width, output.height);
    let sets = before != (mode.width, mode.height) || again;
    let settled = if sets {
        settle_display(shared, driver, output)
    } else {
        scale_display(shared, driver, output)
    };
    let now = (settled.output.width, settled.output.height);
    if sets || now != before {
        shared.vdd_live.lock().size = Some(now);
        shared.desk.resized(now != before);
        // Windows may have put the new size on another side.
        stand_as_before(shared, driver);
    }
    note_settled(shared, driver, &settled);
}

/// How a settle left the display.
#[cfg(any(windows, test, debug_assertions))]
struct Settled {
    output: OutputInfo,
    /// The mode it was to have.
    wanted: Option<VddMode>,
    /// The PC's own screens moved with the change, so it was undone.
    undone: bool,
    /// Windows refused the refresh rate.
    slow: bool,
    /// The desktop was away before or after.
    away: bool,
}

/// Brings the display to what is wanted now: [`Driver::settle`], with a look
/// at the desktop, because a PC can be unlocked while Windows sets the mode,
/// then Windows' scale. Where that can't be had, the smaller size without it.
#[cfg(any(windows, test, debug_assertions))]
fn settle_display(shared: &SharedControl, driver: &impl Driver, output: OutputInfo) -> Settled {
    let away = || shared.second_screen.lock().desktop_away();
    let set = |output| {
        let wanted = super::wanted_with_scale(shared);
        let mode = wanted.map(|wanted| wanted.mode);
        let before = away();
        let (output, undone, slow) = driver.settle(output, mode);
        let scaled = scale::apply(shared, driver, &output, wanted, before);
        let settled = Settled {
            output,
            wanted: mode,
            undone,
            slow,
            away: before || away(),
        };
        (settled, scaled)
    };
    let (settled, scaled) = set(output);
    if scaled {
        return settled;
    }
    set(settled.output).0
}

/// [`settle_display`] for a display that has the size wanted already.
#[cfg(any(windows, test, debug_assertions))]
fn scale_display(shared: &SharedControl, driver: &impl Driver, output: OutputInfo) -> Settled {
    let wanted = super::wanted_with_scale(shared);
    let away = shared.second_screen.lock().desktop_away();
    if !scale::apply(shared, driver, &output, wanted, away) {
        return settle_display(shared, driver, output);
    }
    Settled {
        output,
        wanted: wanted.map(|wanted| wanted.mode),
        undone: false,
        slow: false,
        away: false,
    }
}

/// The display was brought to a mode and stands as `settled`. Where Windows
/// refused a size it offers, what it stands at is noted, so it is tried
/// again at the next connection, and once a locked PC is unlocked. A size it
/// doesn't offer counts as done: trying again would turn the display off and
/// on each time. So does one that was undone: the PC's screens would move
/// and move back each time. A refresh rate it refused counts as done too,
/// unless the desktop was away: then Windows can refuse any.
#[cfg(any(windows, test, debug_assertions))]
fn note_settled(shared: &SharedControl, driver: &impl Driver, settled: &Settled) {
    let (output, wanted) = (&settled.output, settled.wanted);
    let slow_while_away = settled.slow && settled.away && !settled.undone;
    if settled.slow && !slow_while_away {
        shared.vdd_live.lock().refused_rate = wanted;
    }
    let refused = !settled.undone
        && wanted.is_some_and(|mode| {
            (mode.width, mode.height) != (output.width, output.height)
                && driver.offers(output, mode)
        });
    let stands = wanted.map(|mode| VddMode {
        width: output.width,
        height: output.height,
        ..mode
    });
    let settled_for = if refused {
        stands
    } else {
        // Nothing: the next look settles it again.
        wanted.filter(|_| !slow_while_away)
    };
    super::note_settled_for(shared, settled_for);
    let mut state = shared.second_screen.lock();
    state.refused = (refused || slow_while_away).then(|| (settled.away, driver.now()));
}

/// [`Command::CheckKept`]: the reuse rules for the display kept from before,
/// for the iPad connected now. Kept: nothing. Another iPad or saved choice
/// the loaded modes serve: its mode is set, which capture follows. A size
/// the loaded modes lack: the driver is turned off and on, through a start.
#[cfg(any(windows, test, debug_assertions))]
fn check_kept(shared: &SharedControl, driver: &impl Driver, attach_timeout: Duration) {
    let selected = shared.second_screen_chosen();
    if !selected
        || quitting(shared)
        || !shared.client_connected()
        || *shared.vdd_status.lock() != VddStatus::Active
    {
        return;
    }
    let owned = shared.vdd_output.lock().clone();
    let Some(output) = owned.and_then(|name| own_output(driver, &listed(shared, driver), &name))
    else {
        return;
    };
    match reuse(shared, driver, &output) {
        // A pick waiting keeps its request: its Settle runs next.
        Reuse::Keep => {
            if !ending_queued(shared) {
                stand_for_another(shared, driver);
            }
        }
        Reuse::Settle => {
            // Still streaming as when it was queued, and any pick's request
            // taken, in one step; then the saved choice is read.
            let mut again = false;
            if !claim_streaming(shared, |_, state| {
                again = state.refused.is_some();
                state.settle_asked = false;
                true
            }) {
                return;
            }
            let wanted = super::wanted_vdd(shared);
            info!(
                device = %output.device_name,
                "Virtual display kept from before — setting the connected iPad's mode"
            );
            let at = (output.width, output.height);
            let sets = wanted.is_some_and(|mode| (mode.width, mode.height) != at || again);
            let settled = if sets {
                settle_display(shared, driver, output)
            } else {
                scale_display(shared, driver, output)
            };
            let now = (settled.output.width, settled.output.height);
            if sets || now != at {
                shared.vdd_live.lock().size = Some(now);
                stand_as_before(shared, driver);
            } else {
                stand_for_another(shared, driver);
            }
            note_settled(shared, driver, &settled);
        }
        Reuse::Restart => start_again(shared, driver, attach_timeout),
    }
}

/// Turn the display kept from before off and on, for the driver to load the
/// modes the connected iPad needs.
#[cfg(any(windows, test, debug_assertions))]
fn start_again(shared: &SharedControl, driver: &impl Driver, attach_timeout: Duration) {
    // Still streaming as when it was queued, and claimed as a start, in one
    // step: a proof that failed meanwhile has its fallback, and one still
    // running is not judged while the display is off.
    if claim_streaming(shared, |status, state| {
        *status = VddStatus::Attaching;
        state.attaching = true;
        state.forget_proof();
        true
    }) {
        attach(shared, driver, attach_timeout);
    }
}

/// Under the status and state locks: the second screen still streams, with
/// no failure, fallback, release or start recorded since the running
/// command was queued. Only then `claim` runs, under the same locks; whether
/// it claimed is returned.
#[cfg(any(windows, test, debug_assertions))]
fn claim_streaming(
    shared: &SharedControl,
    claim: impl FnOnce(&mut VddStatus, &mut State) -> bool,
) -> bool {
    let mut status = shared.vdd_status.lock();
    let mut state = shared.second_screen.lock();
    let streaming = *status == VddStatus::Active
        && state.failure.is_none()
        && !state.release_requested
        && !state.attaching
        && !ending_queued(shared);
    streaming && claim(&mut status, &mut state)
}

/// Under the status and state locks: a start about to set, turn off or turn
/// on the display has no failure recorded since it was claimed (a proof
/// that expired meanwhile: its fallback runs next) and no release or
/// fallback waiting in the queue. Only then `claim` runs, under the same
/// locks.
#[cfg(any(windows, test, debug_assertions))]
fn claim_start(shared: &SharedControl, claim: impl FnOnce(&mut State)) -> bool {
    let status = shared.vdd_status.lock();
    let mut state = shared.second_screen.lock();
    let failed = state.failure.is_some()
        || matches!(*status, VddStatus::Failed | VddStatus::TaskFailed)
        || ending_queued(shared);
    if failed {
        return false;
    }
    claim(&mut state);
    true
}

/// A release or fallback waits in the worker's queue. The worker runs one
/// command at a time, in order, so it was sent after the running one: the
/// running command leaves the display to it. The queue's lock is taken
/// last, after any other.
#[cfg(any(windows, test, debug_assertions))]
fn ending_queued(shared: &SharedControl) -> bool {
    shared
        .vdd_worker
        .queue
        .lock()
        .commands
        .iter()
        .any(|command| matches!(command, Command::Release | Command::Fallback(_)))
}

/// Tests: whether a settle was asked for and has not run.
#[cfg(any(test, debug_assertions))]
#[doc(hidden)]
pub fn settle_queued(shared: &SharedControl) -> bool {
    shared.second_screen.lock().settle_asked
        || shared
            .vdd_worker
            .queue
            .lock()
            .commands
            .contains(&Command::Settle)
}

/// A Settle for the worker, unless one waits already.
fn queue_settle(shared: &SharedControl) {
    let queued = shared
        .vdd_worker
        .queue
        .lock()
        .commands
        .contains(&Command::Settle);
    if !queued {
        send(shared, Command::Settle);
    }
}

/// The second screen `output` is attached, at its size: the size the app shows.
#[cfg(any(windows, test, debug_assertions))]
fn live_since(shared: &SharedControl, output: &OutputInfo) {
    shared.vdd_live.lock().size = Some((output.width, output.height));
}

/// After a failed Enable: whether the Windows 10 hold may apply. Only on
/// Windows 10 with the driver, so Windows 11 reads nothing more than
/// before, and not while the mirror is blocked, where the failure keeps
/// 0.3.4's handling, as after a timeout.
#[cfg(any(windows, test, debug_assertions))]
fn windows_10_hold_applies(shared: &SharedControl) -> bool {
    shared.second_screen.lock().windows == Windows::Tried
        && !mirror_blocked_now(shared, |_, _| true)
}

/// Puts `shared` in the state after a start that failed for `reason` on
/// Windows 10 with the driver, with no more specific cause, for tests of
/// what the window says.
#[cfg(test)]
pub(crate) fn windows_10_start_failed(shared: &SharedControl, reason: &'static str) {
    note_windows(shared, Some(19045), false, true);
    *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
    let mut status = shared.vdd_status.lock();
    *status = if reason == "enable_failed" {
        VddStatus::TaskFailed
    } else {
        VddStatus::Failed
    };
    let mut state = shared.second_screen.lock();
    state.failure = Some(reason);
    state.windows_10_failed(reason, None, Instant::now());
    assert_eq!(state.windows, Windows::Failed(reason));
}

/// Monitor reads and acquiring the lock can outlast the request. Recheck
/// Stop, the selected mode and Quit at the last point before the call.
/// Quitting waits for an Enable already in flight.
#[cfg(any(windows, test, debug_assertions))]
fn enable(
    shared: &SharedControl,
    driver: &impl Driver,
    selected: impl FnOnce() -> bool,
) -> Option<Result<(), EnableReport>> {
    let _enable = shared.vdd_worker.enable.lock();
    if !selected() {
        return None;
    }
    let enabled = driver.enable()?;
    shared.second_screen.lock().note_toggle(driver.now());
    match enabled {
        Err(report) if crate::vdd::enable_may_finish(report) => {
            shared.second_screen.lock().pending_enable = true;
            shared.vdd_worker.queue.lock().cleanup = Some(TaskFailure::Unknown);
        }
        // The current attach now owns the outcome, including the case
        // where the virtual display must stay on as the only screen.
        Ok(()) => {
            shared.second_screen.lock().pending_enable = false;
            // An old output name may now refer to another Windows display.
            *shared.vdd_output.lock() = None;
            shared.vdd_worker.queue.lock().clear_cleanup();
        }
        Err(_) => {}
    }
    Some(enabled)
}

/// Keep ownership until a Disable actually succeeded, even when the
/// attempt had to stop before it could record a display name.
#[cfg(any(windows, test, debug_assertions))]
fn try_disable(shared: &SharedControl, driver: &impl Driver) -> bool {
    scale::put_back(shared, driver);
    let previous = {
        let mut queue = shared.vdd_worker.queue.lock();
        queue.late = None;
        queue.cleanup.replace(TaskFailure::Unknown)
    };
    shared.second_screen.lock().pending_enable = false;
    let result = driver.disable();
    shared.second_screen.lock().note_toggle(driver.now());
    if let Err(failure) = result {
        // A refused retry says nothing about an earlier timeout or overlap.
        if previous != Some(TaskFailure::Unknown) {
            shared.vdd_worker.queue.lock().cleanup = Some(failure);
        }
        warn!(?failure, "Virtual display turn off was not confirmed");
        return false;
    }
    *shared.vdd_output.lock() = None;
    shared.second_screen.lock().temporary_primary = false;
    shared.vdd_worker.queue.lock().clear_cleanup();
    true
}

#[cfg(any(windows, test, debug_assertions))]
impl Queue {
    fn clear_cleanup(&mut self) {
        self.cleanup = None;
        self.late = None;
    }
}

/// Turn the display off after the gap. Quitting skips it: the quit turns it
/// off at once.
#[cfg(any(windows, test, debug_assertions))]
fn disable(shared: &SharedControl, driver: &impl Driver) {
    if wait_for_toggle_gap(shared, driver, &|| !quitting(shared), false) {
        try_disable(shared, driver);
    }
}

// Only the automatic release checks the owner. Leave an unconfirmed
// Disable to the existing Stop and Quit paths, without scheduling a retry.
#[cfg(any(windows, test, debug_assertions))]
fn release_pending(shared: &SharedControl, driver: &impl Driver) {
    let unclaimed =
        || !quitting(shared) && !ending_queued(shared) && !shared.second_screen.lock().attaching;
    let pending = shared.vdd_worker.queue.lock().cleanup;
    if pending != Some(TaskFailure::Unknown)
        || !wait_for_toggle_gap(shared, driver, &unclaimed, false)
    {
        return;
    }
    let late = shared.vdd_worker.queue.lock().late.take();
    if let Some(late) = late {
        end_late(shared, &late, driver.now());
    }
    if let Some(done) = driver.disable_pending() {
        shared.second_screen.lock().note_toggle(driver.now());
        if done {
            *shared.vdd_output.lock() = None;
            shared.vdd_worker.queue.lock().clear_cleanup();
            shared.sharp_text.forget();
        }
    }
}

/// Turn off a display this host turned on, unless a start claimed it since.
/// Only the claim counts, not the status: a capture generation may publish
/// the status after asking for this.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn release(shared: &SharedControl, driver: &impl Driver) {
    let wanted = || shared.second_screen_chosen() && shared.second_screen.lock().attaching;
    if !needs_release(shared) || wanted() {
        return;
    }
    // Marks when the worker took the request, apart from when the task ran.
    info!("Turning the virtual display off");
    // Stop has no transport left to retry a transient failure. Try once
    // more on this worker, yielding to a new Start or Quit while waiting.
    let still_needed = || !wanted() && !quitting(shared);
    for retry in [false, true] {
        if !wait_for_toggle_gap(shared, driver, &still_needed, retry) {
            return;
        }
        if try_disable(shared, driver) {
            // A start already setting the mode can publish Active after Stop
            // queued this release. Preserve a new claim and any failure notice.
            let mut status = shared.vdd_status.lock();
            if *status == VddStatus::Active {
                *status = VddStatus::WaitingForClient;
            }
            info!("Virtual display turned off");
            shared.sharp_text.forget();
            return;
        }
    }
}

/// Wait out [`MIN_TOGGLE_GAP`]. False when `go_on` turned false meanwhile.
#[cfg(any(windows, test, debug_assertions))]
fn wait_for_toggle_gap(
    shared: &SharedControl,
    driver: &impl Driver,
    go_on: &dyn Fn() -> bool,
    retry_task: bool,
) -> bool {
    let delay = shared
        .second_screen
        .lock()
        .toggle_delay(driver.now(), retry_task);
    if delay.is_zero() {
        return go_on();
    }
    info!(
        wait_ms = delay.as_millis() as u64,
        "Waiting before changing the virtual display again, so Windows doesn't add and \
         remove it in quick succession"
    );
    let until = driver.now() + delay;
    let waits = |on| {
        let few_seconds = delay <= MIN_TOGGLE_GAP;
        let waits = &shared.vdd_worker.waits;
        waits.store(on && few_seconds, std::sync::atomic::Ordering::SeqCst);
    };
    waits(true);
    let mut goes_on = go_on();
    while goes_on && driver.now() < until {
        driver.sleep(until.saturating_duration_since(driver.now()).min(WAIT_STEP));
        goes_on = go_on();
    }
    waits(false);
    goes_on
}

#[cfg(windows)]
struct WindowsDriver<'a> {
    shared: &'a SharedControl,
    /// What the last `prepare` asked of the driver, for the snapshots.
    request: std::cell::RefCell<Option<super::VddRequest>>,
    /// Windows 10: the mark sent before the Enable, or why nothing will be
    /// read for the start (`vdd_log`).
    windows_10:
        std::cell::RefCell<Option<Result<crate::vdd_driver_log::PendingMark, &'static str>>>,
}

/// The driver's log folder, in the driver's folder (`VDDPATH`). Windows 10
/// only: a registry read.
#[cfg(windows)]
fn driver_log_folder() -> Option<std::path::PathBuf> {
    crate::vdd_settings::driver_folder_now().map(|folder| crate::vdd_driver_log::folder_in(&folder))
}

#[cfg(windows)]
impl WindowsDriver<'_> {
    /// After an Enable that succeeded: a driver seen off before it and
    /// running after it started in it, with the file `prepare` wrote, so
    /// keep what that file gives the pointer
    /// (`vdd_settings::record_after_enable`). One already running, or one
    /// that couldn't be read, keeps the record of its own start.
    fn note_start(&self) {
        let request = self.request.borrow();
        let Some(request) = request.as_ref() else {
            return;
        };
        let after = crate::vdd_device::run_state();
        let record = crate::vdd_settings::record_after_enable(
            request.instance,
            after,
            request.settings.as_deref(),
            request.cursor,
        );
        info!(
            started = record.is_some(),
            before = ?request.instance,
            ?after,
            "The virtual display's driver after the Enable"
        );
        if let Some(record) = record {
            self.shared.vdd_cursor.lock().note(record);
        }
    }
}

#[cfg(windows)]
impl Driver for WindowsDriver<'_> {
    fn outputs(&self) -> Vec<OutputInfo> {
        super::listing::outputs(self.shared)
    }

    fn prepare(&self, outputs: &[OutputInfo]) {
        *self.windows_10.borrow_mut() = None;
        *self.request.borrow_mut() = Some(super::prepare_vdd_settings(self.shared, outputs, false));
    }

    fn prepare_windows_10(&self, outputs: &[OutputInfo]) {
        use crate::vdd_driver_log::{PendingMark, HELPER};
        let request = super::prepare_vdd_settings(self.shared, outputs, true);
        // Only a log this start turned on is marked: sent to the one helper
        // thread, `VDDPATH` read there too, and not waited for.
        let mark = if request.driver_log != "on" {
            Err(request.driver_log)
        } else {
            Ok(PendingMark::dispatch(&HELPER, || {
                driver_log_folder().map(|folder| crate::vdd_driver_log::mark(&folder))
            }))
        };
        *self.request.borrow_mut() = Some(request);
        *self.windows_10.borrow_mut() = Some(mark);
    }

    fn after_windows_10_start(&self, start: std::sync::Weak<Windows10Start>) {
        use crate::vdd_driver_log::{DriverLog, HELPER};
        let Some(mark) = self.windows_10.borrow_mut().take() else {
            return;
        };
        // A mark that didn't finish by now (or never started): nothing is
        // parsed as this start's.
        let mark = match mark.and_then(crate::vdd_driver_log::PendingMark::take) {
            Ok(mark) => mark,
            Err(why) => return log_windows_10_driver_log(&start, DriverLog::unread(why)),
        };
        let pending = start.clone();
        let read = move || {
            let log = match driver_log_folder() {
                Some(folder) => crate::vdd_driver_log::read_since(&folder, &mark),
                None => DriverLog::unread("unreadable"),
            };
            log_windows_10_driver_log(&pending, log);
        };
        if !HELPER.start(read) {
            log_windows_10_driver_log(&start, DriverLog::unread("busy"));
        }
    }

    fn prepared_package(&self) -> Option<[u16; 4]> {
        self.request.borrow().as_ref()?.package
    }

    fn uptime(&self) -> Option<Duration> {
        // SAFETY: no arguments; it reads a counter.
        let ms = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
        Some(Duration::from_millis(ms))
    }

    fn set_enabled(&self, enabled: bool) -> bool {
        let done = crate::vdd::set_enabled(enabled, || {});
        if enabled && done {
            self.note_start();
        }
        done
    }

    fn disable(&self) -> Result<(), TaskFailure> {
        crate::vdd::disable_for_stream()
    }

    fn disable_pending(&self) -> Option<bool> {
        crate::vdd::disable_pending()
    }

    fn active_paths(&self) -> Option<Vec<crate::vdd_snapshot::ActivePath>> {
        crate::vdd_snapshot::active_paths(&mut None)
    }

    fn before_enable(&self) -> BeforeEnable {
        let mut config = None;
        let paths = crate::vdd_snapshot::active_paths(&mut config);
        BeforeEnable { paths, config }
    }

    fn extension(
        &self,
        pc: &Monitor,
        current: &[Monitor],
        before: &BeforeEnable,
    ) -> Option<Extension<'_>> {
        let request = self.request.borrow();
        if !matches!(
            request.as_ref()?.instance,
            crate::vdd_settings::DriverRun::Off
        ) {
            return None;
        }
        crate::vdd::extend::plan(pc, current, before.config.as_ref())
    }

    fn confirm_enable(&self) -> bool {
        crate::vdd::enabled_late()
    }

    fn note_late_start(&self) {
        self.note_start();
    }

    fn enable(&self) -> Option<Result<(), EnableReport>> {
        let shared = self.shared.clone();
        let result = crate::vdd::enable(move || attachment_wanted(&shared))?;
        if result.is_ok() {
            self.note_start();
        }
        Some(result)
    }

    fn settle(&self, chosen: OutputInfo, wanted: Option<VddMode>) -> (OutputInfo, bool, bool) {
        let request = self.request.borrow();
        let (chosen, undone, slow) = super::settle_vdd_mode(self.shared, chosen, wanted, || {});
        let before = request.as_ref().map_or(&[][..], |r| &r.before[..]);
        let render = crate::vdd_snapshot::render_card_now(before);
        info!(
            device = %chosen.device_name,
            render = render.as_deref().unwrap_or("unknown"),
            "Virtual display renders on this graphics card"
        );
        (chosen, undone, slow)
    }

    fn scales(&self, display: &str) -> Option<((u32, u32), Scales)> {
        let scales = crate::display_scale::read(display).ok()?;
        Some((crate::vdd_device::running_size(display)?, scales))
    }

    fn set_scale(&self, display: &str, step: i32) -> bool {
        let set = crate::display_scale::set_step(display, step);
        if let Err(code) = set {
            warn!(step, code, "Windows didn't take the second screen's scale");
        }
        set.is_ok()
    }

    fn offers(&self, display: &OutputInfo, mode: VddMode) -> bool {
        let offered = crate::vdd_device::offered_modes(&display.device_name);
        crate::vdd_settings::sizes(&offered).contains(&(mode.width, mode.height))
    }

    fn move_to(&self, side: Placement) -> Result<Vec<Screen>, NotMoved> {
        crate::arrangement::move_to(&mut crate::arrangement::Windows, side)
    }

    fn move_for_now(&self, side: Placement) -> Result<Vec<Screen>, NotMoved> {
        crate::arrangement::move_for_now(&mut crate::arrangement::Windows, side)
    }

    fn monitors(&self) -> Option<Vec<Monitor>> {
        crate::refresh_rates::read_now()
    }

    fn keep_refresh_rates(&self, before: &[Monitor]) {
        let rates = &self.shared.refresh_rates;
        crate::refresh_rates::put_back(&mut crate::refresh_rates::Windows, rates, before);
    }

    fn arrangement(&self) -> Option<Vec<Screen>> {
        use crate::arrangement::Displays;
        crate::arrangement::Windows
            .read()
            .map(|(screens, _)| screens)
    }

    fn keep_primary(&self, before: &[Screen], go: &dyn Fn() -> bool) -> Result<bool, NotMoved> {
        crate::arrangement::keep_primary(&mut crate::arrangement::Windows, before, go)
    }

    fn device(&self) -> Option<DeviceState> {
        crate::vdd_device::query_confirmed()
    }

    fn turned_on(&self) -> TurnedOn {
        if crate::display_guard::last_turn_on_lost_panel() {
            TurnedOn::PanelLost
        } else if crate::display_guard::last_turn_on_alone() {
            TurnedOn::Alone
        } else {
            TurnedOn::Beside
        }
    }

    fn report(&self, failure: Failure) {
        let request = self.request.borrow();
        let device = match failure {
            Failure::Enable(report) => {
                if let Ok(device) = report {
                    super::report_device(self.shared, device);
                }
                report
            }
            Failure::AttachTimeout => {
                // A device that is ready with its monitor means Windows left
                // the desktop off it. The display layout stays the user's.
                let device = crate::vdd_device::query();
                super::report_device(self.shared, device);
                Ok(device)
            }
            Failure::Cancelled(waited) => {
                info!(
                    waited_ms = waited.as_millis() as u64,
                    "Virtual display had not attached when the attempt ended"
                );
                Ok(crate::vdd_device::query())
            }
            // It attached, so the device is fine; the snapshot shows the
            // card and the paths it got.
            Failure::Unproven(_) => Ok(crate::vdd_device::query()),
        };
        super::log_failure_snapshot(device, request.as_ref());
    }

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrangement::Failed;
    use crate::capture::tests::{
        connect_buttons, connect_ipad, connect_ipad_at, connect_tablet, connect_viewer,
        prepare_for_connected, reconcile_virtual_display,
    };
    use crate::transport::link::LinkId;
    use crate::vdd_settings::{Orientation, TextSize};
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::Ordering;

    /// Every Windows has a build number to read.
    #[cfg(windows)]
    #[test]
    fn this_windows_build_reads_from_the_registry() {
        let build = windows_build().expect("a build number");
        assert!(build >= 10240, "{build}");
    }

    /// Native, on a Windows 11 PC: the startup check reads the real build,
    /// and a Second screen connection starts the second screen as before.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs Windows 11"]
    fn this_windows_11_pc_tries_the_second_screen() {
        let shared = second_screen_selected();
        check_windows(&shared);
        assert!(!windows_unsupported(&shared), "{:?}", windows_build());
        connect_viewer(&shared);
        let now = Instant::now();
        note_connected(&shared, now);
        assert_eq!(next_step(&shared, now), Step::Attach);
        assert!(!windows_notice(&shared, now));
    }

    /// The iPad's connect timeout in 0.3.1 and 0.3.2: it disconnects when no
    /// frame has decoded this long after the handshake.
    const IPAD_TIMEOUT: Duration = Duration::from_secs(10);
    /// The default attach wait after Enable.
    const ATTACH_TIMEOUT: Duration =
        Duration::from_secs(crate::capture::VDD_ATTACH_TIMEOUT_DEFAULT_SECS);
    /// The attach wait in 0.3.2, now only through `ETERNAL_VDD_TIMEOUT_SECS`.
    const SHORT_TIMEOUT: Duration = Duration::from_secs(10);

    fn secs(seconds: f64) -> Duration {
        Duration::from_secs_f64(seconds)
    }

    /// Runs `action` once, the first time the paused clock reaches `at`.
    struct Once {
        at: Duration,
        done: Cell<bool>,
    }

    impl Once {
        fn at(at: Duration) -> Self {
            Self {
                at,
                done: Cell::new(false),
            }
        }

        fn run(&self, elapsed: Duration, action: impl FnOnce()) {
            if elapsed >= self.at && !self.done.replace(true) {
                action();
            }
        }
    }

    fn second_screen_selected() -> SharedControl {
        let shared = SharedControl::new(9876, 15_000_000);
        shared
            .running
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        *shared.vdd_status.lock() = VddStatus::WaitingForClient;
        shared
    }

    fn disconnect(shared: &SharedControl) {
        assert!(shared.session.lock().link_lost(LinkId::Udp).client_lost);
    }

    #[test]
    fn a_picture_viewer_can_wake_the_screen_once_after_ten_minutes_away() {
        let s = second_screen_selected();
        let mut viewers = PictureViewers::default();
        let now = Instant::now();
        connect_ipad(&s, 1, (1488, 2266));
        assert!(viewers.arrived(&s, now));
        let end = now + secs(3600.0);
        assert!(!viewers.arrived(&s, end));
        disconnect(&s);
        assert!(!viewers.arrived(&s, end));

        connect_ipad(&s, 2, (1488, 2266));
        assert!(viewers.arrived(&s, end));
        disconnect(&s);
        connect_ipad(&s, 1, (1488, 2266));
        assert!(!viewers.arrived(&s, end + secs(599.0)));
        // Even a quiet reconnect starts a new interval when the stream stops.
        viewers.ended(end + secs(601.0));
        disconnect(&s);
        connect_ipad(&s, 1, (1488, 2266));
        assert!(!viewers.arrived(&s, end + secs(1200.0)));
        disconnect(&s);
        assert!(!viewers.arrived(&s, end + secs(1200.0)));
        connect_ipad(&s, 1, (1488, 2266));
        assert!(viewers.arrived(&s, end + secs(1800.0)));
    }

    #[test]
    fn buttons_and_tablet_sessions_do_not_count_as_a_picture() {
        let mut s = second_screen_selected();
        let mut viewers = PictureViewers::default();
        let now = Instant::now();
        connect_buttons(&s, 1);
        assert!(!viewers.arrived(&s, now));
        disconnect(&s);
        s.tablet_mode = true;
        connect_ipad(&s, 1, (1488, 2266));
        assert!(!viewers.arrived(&s, now));
        disconnect(&s);
        s.tablet_mode = false;
        // A capture from before the mode change still has the old mode.
        connect_tablet(&s, 1);
        assert!(!viewers.arrived(&s, now));
        disconnect(&s);
        connect_ipad(&s, 1, (1488, 2266));
        assert!(viewers.arrived(&s, now));
    }

    fn output(name: &str, primary: bool) -> OutputInfo {
        OutputInfo {
            adapter_index: 0,
            output_index: 0,
            device_name: name.to_string(),
            width: 1920,
            height: 1080,
            left: if primary { 0 } else { -1920 },
            top: 0,
            is_primary: primary,
            adapter_name: "Test GPU".to_string(),
            adapter_id: (0, 1),
        }
    }

    /// What the worker asked of a [`FakeDriver`], in order.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Call {
        Prepare,
        /// Windows 10's prepare, with the driver's log on.
        PrepareWindows10,
        /// Windows 10: the driver's log read.
        LogRead,
        Enable,
        Disable,
        Settle,
        MoveTo(Side),
        /// Moved, not saved.
        MoveForNow(Side),
        Report(Failure),
    }

    type IdentityRead<'a> = &'a dyn Fn(Duration) -> Option<Vec<crate::vdd_snapshot::ActivePath>>;
    /// Given the screens read before the Enable and whether to go on once
    /// Windows checked the change.
    type KeepPrimary<'a> = &'a dyn Fn(&[Screen], &dyn Fn() -> bool) -> Result<bool, NotMoved>;

    /// A driver on a paused clock. Enable takes `enable_takes`, and the
    /// display attaches `attach_after` later, or never. `on_sleep` sees the
    /// clock each time the host waits, as the transport's ticks would.
    /// With `enable_fails`, the Enable task reports that instead. Setting
    /// the mode after the attach takes `settle_takes`. `turned_on` says how the
    /// Enable left the PC's screens.
    struct FakeDriver<'a> {
        screens: Option<&'a dyn Fn(Duration) -> Vec<OutputInfo>>,
        paths: Option<IdentityRead<'a>>,
        enable_already_done: bool,
        start: Instant,
        elapsed: Cell<Duration>,
        enable_takes: Duration,
        settle_takes: Duration,
        attach_after: Option<Duration>,
        on_since: Cell<Option<Duration>>,
        toggles: RefCell<Vec<(Duration, bool)>>,
        on_sleep: &'a dyn Fn(Duration),
        enable_fails: Option<EnableReport>,
        confirm_at: Option<Duration>,
        disable_failures: Cell<u32>,
        disable_rejected: Cell<bool>,
        turned_on: TurnedOn,
        /// What the device reads while it is on and no display has attached
        /// yet; `None` when it can't be read. Attached, it reads ready.
        device_until_attached: Option<DeviceState>,
        /// When set, what the device reads that long after it was turned on,
        /// in place of `device_until_attached`: the last entry not later.
        device_since_on: Vec<(Duration, Option<DeviceState>)>,
        calls: RefCell<Vec<Call>>,
        /// The mode each settle was asked for.
        wanted: RefCell<Vec<Option<VddMode>>>,
        /// Where a settle leaves the display; by default the mode asked for.
        settle_to: Cell<Option<(u32, u32)>>,
        /// The PC's screens move with each change, so it is undone.
        undoes: Cell<bool>,
        /// Windows refuses the refresh rate.
        refuses_rate: Cell<bool>,
        /// The step of Windows' scale the display is at, the most it offers
        /// from 100 % up, and those asked for. None: Windows can't say.
        step: Cell<i32>,
        steps: Cell<Option<i32>>,
        scaled: RefCell<Vec<i32>>,
        /// Windows says it set a scale and doesn't.
        keeps_scale: Cell<bool>,
        /// It takes the first one, and from then on it neither takes another
        /// nor answers.
        sticks: Cell<bool>,
        /// It says at once that it doesn't, as while the PC is locked.
        takes_no_scale: Cell<bool>,
        /// So many more questions for the scale have no answer.
        blind_reads: Cell<u32>,
        /// The display's size, once a settle or the test set it.
        size: Cell<Option<(u32, u32)>>,
        /// It still runs with an earlier version's list, which has every
        /// size one way up only, until it is turned on again.
        old_list: Cell<bool>,
        /// Windows doesn't offer the sizes asked for, whatever its list says.
        not_offered: Cell<bool>,
        /// When the PC's monitors were read, and given their refresh rates
        /// back: after so many calls.
        monitors_read: RefCell<Vec<usize>>,
        rates_kept: RefCell<Vec<usize>>,
        /// The sizes settles set: only those that changed the display.
        sets: RefCell<Vec<(u32, u32)>>,
        /// Runs once, at the next listing: what happens elsewhere while the
        /// worker lists the displays.
        on_outputs: Cell<Option<&'a dyn Fn()>>,
        on_arrangement: Option<&'a dyn Fn()>,
        /// The screens read before the Enable.
        arranged: Option<Vec<Screen>>,
        /// What putting the PC's primary display back does, given the
        /// screens read before the Enable; by default the screens are not
        /// those. Each time it was asked, and with what.
        keeps_primary: Option<KeepPrimary<'a>>,
        primary_kept: RefCell<Vec<(Duration, Vec<Screen>)>>,
        /// Windows 10: the driver log's mark stalls on its helper until this
        /// channel's sender is dropped.
        stalled_mark: Option<std::sync::Arc<Mutex<std::sync::mpsc::Receiver<()>>>>,
        mark: RefCell<Option<crate::vdd_driver_log::PendingMark>>,
    }

    impl<'a> FakeDriver<'a> {
        fn new(
            enable_takes: Duration,
            attach_after: Option<Duration>,
            on_sleep: &'a dyn Fn(Duration),
        ) -> Self {
            Self {
                start: Instant::now(),
                elapsed: Cell::new(Duration::ZERO),
                enable_takes,
                settle_takes: Duration::ZERO,
                attach_after,
                on_since: Cell::new(None),
                toggles: RefCell::new(Vec::new()),
                on_sleep,
                screens: None,
                paths: None,
                enable_already_done: false,
                enable_fails: None,
                confirm_at: None,
                disable_failures: Cell::new(0),
                disable_rejected: Cell::new(false),
                turned_on: TurnedOn::Beside,
                device_until_attached: None,
                device_since_on: Vec::new(),
                calls: RefCell::new(Vec::new()),
                wanted: RefCell::new(Vec::new()),
                settle_to: Cell::new(None),
                undoes: Cell::new(false),
                refuses_rate: Cell::new(false),
                step: Cell::new(0),
                steps: Cell::new(Some(4)),
                scaled: RefCell::new(Vec::new()),
                keeps_scale: Cell::new(false),
                sticks: Cell::new(false),
                takes_no_scale: Cell::new(false),
                blind_reads: Cell::new(0),
                size: Cell::new(None),
                old_list: Cell::new(false),
                not_offered: Cell::new(false),
                monitors_read: RefCell::new(Vec::new()),
                rates_kept: RefCell::new(Vec::new()),
                sets: RefCell::new(Vec::new()),
                on_outputs: Cell::new(None),
                on_arrangement: None,
                arranged: None,
                keeps_primary: None,
                primary_kept: RefCell::new(Vec::new()),
                stalled_mark: None,
                mark: RefCell::new(None),
            }
        }

        fn calls(&self) -> Vec<Call> {
            self.calls.borrow().clone()
        }

        /// The displays as Windows lists them now.
        fn listing(&self) -> Vec<OutputInfo> {
            if let Some(screens) = self.screens {
                return screens(self.elapsed.get());
            }
            let mut outputs = vec![output("primary", true)];
            let attached = self
                .on_since
                .get()
                .zip(self.attach_after)
                .is_some_and(|(on, after)| self.elapsed.get() >= on + after);
            if attached {
                let mut display = output("virtual", false);
                if let Some((width, height)) = self.size.get() {
                    (display.width, display.height) = (width, height);
                }
                outputs.push(display);
            }
            outputs
        }
    }

    impl Driver for FakeDriver<'_> {
        fn confirm_enable(&self) -> bool {
            self.confirm_at.is_none_or(|at| self.elapsed.get() == at)
        }

        fn active_paths(&self) -> Option<Vec<crate::vdd_snapshot::ActivePath>> {
            match self.paths {
                Some(read) => read(self.elapsed.get()),
                None => Some(fake_paths(&self.listing())),
            }
        }

        fn arrangement(&self) -> Option<Vec<Screen>> {
            if let Some(on_read) = self.on_arrangement {
                on_read();
            }
            self.arranged.clone()
        }

        fn keep_primary(&self, before: &[Screen], go: &dyn Fn() -> bool) -> Result<bool, NotMoved> {
            self.primary_kept
                .borrow_mut()
                .push((self.elapsed.get(), before.to_vec()));
            self.keeps_primary
                .map_or(Err(NotMoved::NotExtended), |keep| keep(before, go))
        }

        fn device(&self) -> Option<DeviceState> {
            if self.on_since.get().is_none() {
                return Some(DeviceState::Problem(22));
            }
            if self.outputs().iter().any(|output| !output.is_primary) {
                return Some(DeviceState::Ready);
            }
            let since_on = self.elapsed.get() - self.on_since.get().unwrap_or_default();
            match self
                .device_since_on
                .iter()
                .rev()
                .find(|(at, _)| *at <= since_on)
            {
                Some((_, device)) => *device,
                None if self.device_since_on.is_empty() => self.device_until_attached,
                None => None,
            }
        }

        fn outputs(&self) -> Vec<OutputInfo> {
            if let Some(hook) = self.on_outputs.take() {
                hook();
            }
            self.listing()
        }

        fn prepare(&self, outputs: &[OutputInfo]) {
            assert!(outputs.iter().any(|output| output.is_primary));
            self.calls.borrow_mut().push(Call::Prepare);
        }

        fn prepare_windows_10(&self, outputs: &[OutputInfo]) {
            assert!(outputs.iter().any(|output| output.is_primary));
            self.calls.borrow_mut().push(Call::PrepareWindows10);
            if let Some(stall) = &self.stalled_mark {
                let stall = std::sync::Arc::clone(stall);
                let helper: &'static crate::vdd_driver_log::Helper =
                    Box::leak(Box::new(crate::vdd_driver_log::Helper::new()));
                *self.mark.borrow_mut() = Some(crate::vdd_driver_log::PendingMark::dispatch(
                    helper,
                    move || {
                        let _ = stall.lock().recv();
                        Some(crate::vdd_driver_log::Mark::default())
                    },
                ));
            }
        }

        fn after_windows_10_start(&self, start: std::sync::Weak<Windows10Start>) {
            self.calls.borrow_mut().push(Call::LogRead);
            if let Some(Err(why)) = self.mark.borrow_mut().take().map(|m| m.take()) {
                return log_windows_10_driver_log(
                    &start,
                    crate::vdd_driver_log::DriverLog::unread(why),
                );
            }
            log_windows_10_driver_log(
                &start,
                crate::vdd_driver_log::parse(
                    "[x] [INFO] Driver Starting\r\n[x] [INFO] IDDCX Version: 0x1500\r\n",
                ),
            );
        }

        fn prepared_package(&self) -> Option<[u16; 4]> {
            Some([23, 40, 36, 27])
        }

        fn uptime(&self) -> Option<Duration> {
            Some(Duration::from_secs(600) + self.elapsed.get())
        }

        fn enable(&self) -> Option<Result<(), EnableReport>> {
            if self.enable_already_done {
                return Some(Ok(()));
            }
            Some(match self.enable_fails {
                Some(report) => {
                    self.sleep(self.enable_takes);
                    self.calls.borrow_mut().push(Call::Enable);
                    self.on_since.set(None);
                    Err(report)
                }
                None if self.set_enabled(true) => Ok(()),
                None => Err(Err("display task failed")),
            })
        }

        fn settle(
            &self,
            mut chosen: OutputInfo,
            wanted: Option<VddMode>,
        ) -> (OutputInfo, bool, bool) {
            self.wanted.borrow_mut().push(wanted);
            self.sleep(self.settle_takes);
            self.calls.borrow_mut().push(Call::Settle);
            if let Some(size) = self.settle_to.get().or(wanted.map(|m| (m.width, m.height))) {
                if size != (chosen.width, chosen.height) {
                    self.sets.borrow_mut().push(size);
                }
                (chosen.width, chosen.height) = size;
                self.size.set(Some(size));
            }
            (chosen, self.undoes.get(), self.refuses_rate.get())
        }

        fn scales(&self, _display: &str) -> Option<((u32, u32), Scales)> {
            self.on_since.get()?;
            if let Some(less) = self.blind_reads.get().checked_sub(1) {
                self.blind_reads.set(less);
                return None;
            }
            let scales = Scales::from_steps(0, self.step.get(), self.steps.get()?)?;
            Some((self.size.get()?, scales))
        }

        fn set_scale(&self, _display: &str, step: i32) -> bool {
            assert!(self.on_since.get().is_some(), "the display is off");
            if self.takes_no_scale.get() {
                return false;
            }
            self.scaled.borrow_mut().push(step);
            if self.sticks.get() {
                if self.scaled.borrow().len() == 1 {
                    self.step.set(step);
                }
                self.blind_reads.set(u32::MAX);
            } else if !self.keeps_scale.get() {
                self.step.set(step);
            }
            true
        }

        fn offers(&self, display: &OutputInfo, mode: VddMode) -> bool {
            let turned = mode.upright() != (display.height > display.width);
            !(self.not_offered.get() || turned && self.old_list.get())
        }

        fn monitors(&self) -> Option<Vec<Monitor>> {
            let calls = self.calls.borrow().len();
            self.monitors_read.borrow_mut().push(calls);
            Some(Vec::new())
        }

        fn keep_refresh_rates(&self, _before: &[Monitor]) {
            let calls = self.calls.borrow().len();
            self.rates_kept.borrow_mut().push(calls);
        }

        fn move_to(&self, side: Placement) -> Result<Vec<Screen>, NotMoved> {
            self.calls.borrow_mut().push(Call::MoveTo(side.side()));
            Ok(Vec::new())
        }

        fn move_for_now(&self, side: Placement) -> Result<Vec<Screen>, NotMoved> {
            self.calls.borrow_mut().push(Call::MoveForNow(side.side()));
            Ok(Vec::new())
        }

        fn turned_on(&self) -> TurnedOn {
            self.turned_on
        }

        fn report(&self, failure: Failure) {
            self.calls.borrow_mut().push(Call::Report(failure));
        }

        fn disable(&self) -> Result<(), TaskFailure> {
            if self.set_enabled(false) {
                Ok(())
            } else if self.disable_rejected.get() {
                Err(TaskFailure::Rejected)
            } else {
                Err(TaskFailure::Unknown)
            }
        }

        fn set_enabled(&self, enabled: bool) -> bool {
            if enabled {
                self.sleep(self.enable_takes);
            }
            self.calls
                .borrow_mut()
                .push(if enabled { Call::Enable } else { Call::Disable });
            self.toggles
                .borrow_mut()
                .push((self.elapsed.get(), enabled));
            if !enabled && self.disable_failures.get() > 0 {
                self.disable_failures.set(self.disable_failures.get() - 1);
                return false;
            }
            self.on_since.set(enabled.then(|| self.elapsed.get()));
            self.old_list.set(self.old_list.get() && !enabled);
            true
        }

        fn now(&self) -> Instant {
            self.start + self.elapsed.get()
        }

        fn sleep(&self, duration: Duration) {
            // Report every 50 ms, as often as the transport ticks.
            let end = self.elapsed.get() + duration;
            while self.elapsed.get() < end {
                let step = (end - self.elapsed.get()).min(Duration::from_millis(50));
                self.elapsed.set(self.elapsed.get() + step);
                (self.on_sleep)(self.elapsed.get());
            }
        }
    }

    /// Field data (Windows 10 and 11): the Enable task succeeds, the device
    /// runs, and Windows never adds its monitor. The attempt waited out the
    /// whole attach timeout every time. It now ends once the device has run
    /// with no monitor for NO_MONITOR_WAIT, as an attach timeout, with one
    /// Enable and one Disable, and is remembered as before.
    #[test]
    fn a_device_that_runs_with_no_monitor_ends_the_wait_early() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Attach);
        let on_sleep = |_: Duration| {};
        let mut driver = FakeDriver::new(secs(2.0), None, &on_sleep);
        driver.device_until_attached = Some(DeviceState::NoMonitor);
        attach(&shared, &driver, ATTACH_TIMEOUT);

        let toggles = driver.toggles.borrow().clone();
        assert_eq!(toggles.len(), 2, "{toggles:?}");
        let waited = toggles[1].0 - toggles[0].0;
        assert!(!toggles[1].1, "{toggles:?}");
        assert!(
            waited >= NO_MONITOR_WAIT && waited < NO_MONITOR_WAIT + DEVICE_READ_EVERY + secs(0.5),
            "waited {waited:?}"
        );
        assert!(driver
            .calls()
            .contains(&Call::Report(Failure::AttachTimeout)));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert_eq!(remembered_failure(&shared), Some("attach_timeout"));
    }

    /// The messages `run` logs on this thread.
    fn messages(run: impl FnOnce()) -> Vec<String> {
        use tracing_subscriber::prelude::*;
        type Seen = std::sync::Arc<Mutex<Vec<String>>>;
        struct Lines(Seen);
        impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Lines {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _: tracing_subscriber::layer::Context<'_, S>,
            ) {
                struct Message(Option<String>);
                impl tracing::field::Visit for Message {
                    fn record_debug(
                        &mut self,
                        field: &tracing::field::Field,
                        value: &dyn std::fmt::Debug,
                    ) {
                        if field.name() == "message" {
                            self.0 = Some(format!("{value:?}"));
                        }
                    }
                }
                let mut message = Message(None);
                event.record(&mut message);
                self.0.lock().extend(message.0);
            }
        }
        crate::logging::prepare_log_capture();
        let seen: Seen = Default::default();
        let _capture = tracing::subscriber::set_default(
            tracing_subscriber::registry().with(Lines(std::sync::Arc::clone(&seen))),
        );
        run();
        let lines = seen.lock().clone();
        lines
    }

    /// The Windows 10 lines among `lines`: the start's and its driver log's.
    fn windows_10_lines(lines: &[String]) -> Vec<&String> {
        lines
            .iter()
            .filter(|line| {
                line.starts_with("Second screen start before Windows 11:")
                    || line.starts_with("Second screen driver log before Windows 11:")
            })
            .collect()
    }

    /// A start on `build` (`forced`: the tester's override), with the
    /// driver, whose device runs with no monitor: the driver's calls, the
    /// Windows 10 lines, and the state after.
    fn start_with_no_monitor(
        build: Option<u32>,
        forced: bool,
    ) -> (Vec<Call>, Vec<String>, SharedControl) {
        let shared = second_screen_selected();
        note_windows(&shared, build, forced, true);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let on_sleep = |_: Duration| {};
        let mut driver = FakeDriver::new(secs(2.0), None, &on_sleep);
        driver.device_until_attached = Some(DeviceState::NoMonitor);
        let lines = messages(|| attach(&shared, &driver, ATTACH_TIMEOUT));
        (driver.calls(), lines, shared)
    }

    /// Windows 11, an unknown build, and the tester's override on Windows
    /// 10: a start whose device runs with no monitor makes exactly the
    /// base's calls (no driver log read), logs no Windows 10 line, and is
    /// remembered as before.
    #[test]
    fn a_start_off_windows_10_is_as_before() {
        for (build, forced) in [(Some(22631), false), (None, false), (Some(19045), true)] {
            let (calls, lines, shared) = start_with_no_monitor(build, forced);
            assert_eq!(
                calls,
                [
                    Call::Prepare,
                    Call::Enable,
                    Call::Report(Failure::AttachTimeout),
                    Call::Disable
                ],
                "{build:?} {forced}"
            );
            assert!(windows_10_lines(&lines).is_empty(), "{lines:?}");
            assert_eq!(windows_10_for_copy(&shared), None);
            assert_eq!(shared.second_screen.lock().windows, Windows::Supported);
            assert_eq!(remembered_failure(&shared), Some("attach_timeout"));
            assert_eq!(
                shared
                    .vdd_worker
                    .windows_10_enables
                    .load(std::sync::atomic::Ordering::Relaxed),
                0
            );
        }
    }

    #[test]
    fn a_slow_read_cannot_attach_a_later_driver_failure_to_an_earlier_start() {
        let shared = second_screen_selected();
        note_windows(&shared, Some(19045), false, true);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let previous = std::sync::Arc::new(Windows10Start {
            outcome: "no_monitor",
            waited: Duration::from_secs(10),
            enables: 1,
            package: None,
            log: std::sync::OnceLock::new(),
        });
        let delayed = std::sync::Arc::downgrade(&previous);
        *shared.vdd_worker.windows_10_start.lock() = Some(previous);
        shared
            .vdd_worker
            .windows_10_enables
            .store(1, Ordering::Relaxed);
        assert_eq!(
            windows_10_for_copy(&shared).as_deref(),
            Some("win10_start=no_monitor win10_waited_ms=10000 win10_package=unknown win10_enables=1\nvdd_log=pending")
        );

        let on_sleep = |_: Duration| {
            // Already retired during the new Enable, even before its result.
            assert!(delayed.upgrade().is_none());
            assert_eq!(windows_10_for_copy(&shared), None);
        };
        let mut driver = FakeDriver::new(secs(2.0), None, &on_sleep);
        driver.device_until_attached = Some(DeviceState::NoMonitor);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        let local = windows_10_for_copy(&shared).unwrap();
        assert!(local.starts_with("win10_start=no_monitor win10_waited_ms="));
        assert!(local.contains(" win10_package=23.40.36.27 "), "{local}");
        assert!(!local.contains("win10_uptime_s="));
        assert!(local.contains(" win10_enables=2\nvdd_log=found vdd_log_adapter=pending "));
        assert_eq!(local.lines().count(), 2);
        let late_log = crate::vdd_driver_log::parse(
            "[INFO] Driver Starting\n[ERROR] Failed to initialize adapter. Status: -1\n",
        );
        let lines = messages(|| log_windows_10_driver_log(&delayed, late_log));
        assert!(windows_10_lines(&lines).is_empty());
        assert_eq!(windows_10_for_copy(&shared), Some(local));
    }

    /// Windows 10 with the driver: the start is handled as on the base, with
    /// the hold after it and its fallback line first. Its only additions are
    /// the driver's log in the prepare and, once the result is out, the
    /// start's line and the driver log's read, off the worker in the app.
    #[test]
    fn a_windows_10_start_is_the_bases_with_its_line() {
        let (calls, all, shared) = start_with_no_monitor(Some(19045), false);
        // The fallback's own line, then the Windows 10 lines.
        let fallback = all
            .iter()
            .position(|line| line.starts_with("Windows added no monitor"))
            .expect("the fallback line");
        let start = all
            .iter()
            .position(|line| line.starts_with("Second screen start before Windows 11:"))
            .expect("the start line");
        assert!(fallback < start, "{all:?}");
        let lines: Vec<String> = windows_10_lines(&all).into_iter().cloned().collect();
        assert_eq!(
            calls,
            [
                Call::PrepareWindows10,
                Call::Enable,
                Call::Report(Failure::AttachTimeout),
                Call::Disable,
                Call::LogRead,
            ]
        );
        let state = shared.second_screen.lock();
        assert_eq!(
            state.windows,
            Windows::Failed("attach_timeout"),
            "as on the base"
        );
        assert_eq!(state.failure, Some(WINDOWS_10_FAILED));
        drop(state);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].starts_with(
                "Second screen start before Windows 11: win10_start=no_monitor win10_waited_ms="
            ) && lines[0].contains(" win10_uptime_s=")
                && lines[0].ends_with(" win10_enables=1"),
            "{}",
            lines[0]
        );
        assert_eq!(
            lines[1],
            "Second screen driver log before Windows 11: win10_start=no_monitor vdd_log=found \
             vdd_log_adapter=pending vdd_log_adapter_status=none vdd_log_monitor=none \
             vdd_log_monitor_status=none vdd_log_iddcx=0x1500"
        );
        // One that attaches, and one whose Enable fails, have their lines.
        let shared = second_screen_selected();
        note_windows(&shared, Some(19045), false, true);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let on_sleep = |_: Duration| {};
        let works = FakeDriver::new(secs(2.0), Some(secs(0.5)), &on_sleep);
        let lines = messages(|| attach(&shared, &works, ATTACH_TIMEOUT));
        assert_eq!(works.calls()[..2], [Call::PrepareWindows10, Call::Enable]);
        assert_eq!(
            works.calls().last(),
            Some(&Call::LogRead),
            "after the publication"
        );
        assert_eq!(shared.vdd_output.lock().as_deref(), Some("virtual"));
        assert!(windows_10_lines(&lines)[0].contains("win10_start=attached "));
        assert!(windows_10_for_copy(&shared)
            .unwrap()
            .contains("win10_package=23.40.36.27"));
        assert!(!lines.iter().any(|line| line.contains("win10_package=")));
        let shared = second_screen_selected();
        note_windows(&shared, Some(19045), false, true);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let mut fails = FakeDriver::new(secs(2.0), None, &on_sleep);
        fails.enable_fails = Some(Err("display task failed"));
        let lines = messages(|| attach(&shared, &fails, ATTACH_TIMEOUT));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::TaskFailed);
        assert!(windows_10_for_copy(&shared)
            .unwrap()
            .contains("win10_package=23.40.36.27"));
        assert!(
            windows_10_lines(&lines)[0].contains("win10_start=enable_failed win10_waited_ms=0 ")
        );
    }

    /// Windows 10: the driver log's mark stalls on its helper (a hung disk
    /// or share). The worker never waits for it: the start, its fallback
    /// line and its state run as on the base, and the read after it parses
    /// nothing, saying the mark never finished.
    #[test]
    fn a_stalled_mark_never_holds_up_a_windows_10_start() {
        let shared = second_screen_selected();
        note_windows(&shared, Some(19045), false, true);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let (release, stall) = std::sync::mpsc::channel::<()>();
        let on_sleep = |_: Duration| {};
        let mut driver = FakeDriver::new(secs(2.0), None, &on_sleep);
        driver.device_until_attached = Some(DeviceState::NoMonitor);
        driver.stalled_mark = Some(std::sync::Arc::new(Mutex::new(stall)));
        let started = Instant::now();
        let all = messages(|| attach(&shared, &driver, ATTACH_TIMEOUT));
        assert!(
            started.elapsed() < secs(1.0),
            "no wait: {:?}",
            started.elapsed()
        );
        assert_eq!(
            driver.calls(),
            [
                Call::PrepareWindows10,
                Call::Enable,
                Call::Report(Failure::AttachTimeout),
                Call::Disable,
                Call::LogRead,
            ]
        );
        assert_eq!(remembered_failure(&shared), Some(WINDOWS_10_FAILED));
        let fallback = all
            .iter()
            .position(|line| line.starts_with("Windows added no monitor"))
            .expect("the fallback line");
        let lines = windows_10_lines(&all);
        assert_eq!(lines.len(), 2, "{all:?}");
        assert!(all.iter().position(|line| line == lines[0]).unwrap() > fallback);
        assert!(
            lines[1].starts_with(
                "Second screen driver log before Windows 11: win10_start=no_monitor vdd_log=no_mark \
                 vdd_log_adapter=unknown "
            ),
            "{}",
            lines[1]
        );
        assert!(windows_10_for_copy(&shared)
            .unwrap()
            .contains("\nvdd_log=no_mark "));
        drop(release);
    }

    /// The early end needs a device that runs with no monitor all along. A
    /// monitor that is there (Windows kept the desktop off it, and the user
    /// may still choose Extend), a device that can't be read, or one that
    /// attaches before NO_MONITOR_WAIT keeps the whole wait, or attaches.
    #[test]
    fn only_a_device_with_no_monitor_all_along_ends_the_wait_early() {
        for device in [
            Some(DeviceState::Ready),
            Some(DeviceState::NotStarted),
            None,
        ] {
            let shared = second_screen_selected();
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
            let on_sleep = |_: Duration| {};
            let mut driver = FakeDriver::new(secs(2.0), None, &on_sleep);
            driver.device_until_attached = device;
            attach(&shared, &driver, ATTACH_TIMEOUT);
            let toggles = driver.toggles.borrow().clone();
            let waited = toggles[1].0 - toggles[0].0;
            assert!(waited >= ATTACH_TIMEOUT, "{device:?}: waited {waited:?}");
        }
        // No monitor for a while, then the display attaches in time.
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let on_sleep = |_: Duration| {};
        let mut driver = FakeDriver::new(secs(2.0), Some(NO_MONITOR_WAIT - secs(1.0)), &on_sleep);
        driver.device_until_attached = Some(DeviceState::NoMonitor);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert_eq!(remembered_failure(&shared), None);
    }

    /// Review r1: only a confirmed absence counts. A monitor that hasn't
    /// started, or a read that isn't certain (`None`), never ends the wait,
    /// however long it lasts; the 10 s count starts at the first confirmed
    /// absence and starts over when it stops.
    #[test]
    fn the_early_end_counts_only_confirmed_absence_and_starts_over() {
        let run = |schedule: Vec<(Duration, Option<DeviceState>)>,
                   attach_after: Option<Duration>| {
            let shared = second_screen_selected();
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
            let on_sleep = |_: Duration| {};
            let mut driver = FakeDriver::new(secs(2.0), attach_after, &on_sleep);
            driver.device_since_on = schedule;
            attach(&shared, &driver, ATTACH_TIMEOUT);
            let toggles = driver.toggles.borrow().clone();
            let waited = toggles.get(1).map(|(at, _)| *at - toggles[0].0);
            let status = *shared.vdd_status.lock();
            (status, waited)
        };
        // A monitor still on its way for longer than 10 s, then attached.
        let (status, _) = run(vec![(secs(0.0), None)], Some(secs(14.0)));
        assert_eq!(
            status,
            VddStatus::Active,
            "a pending monitor ended the wait"
        );
        // Uncertain all along: the whole wait, as before.
        let (status, waited) = run(vec![(secs(0.0), None)], None);
        assert_eq!(status, VddStatus::Failed);
        assert!(waited.unwrap() >= ATTACH_TIMEOUT, "{waited:?}");
        // Uncertain for 5 s, then a confirmed absence: 10 s from then. Reads
        // come once a second, so a change is seen up to one read late, and
        // the count ends up to one read late.
        let (_, waited) = run(
            vec![(secs(0.0), None), (secs(5.0), Some(DeviceState::NoMonitor))],
            None,
        );
        let waited = waited.unwrap();
        assert!(
            waited >= secs(15.0) && waited < secs(15.0) + DEVICE_READ_EVERY * 2 + secs(0.5),
            "{waited:?}"
        );
        // A confirmed absence broken by an uncertain read starts over.
        let (_, waited) = run(
            vec![
                (secs(0.0), Some(DeviceState::NoMonitor)),
                (secs(8.0), None),
                (secs(9.0), Some(DeviceState::NoMonitor)),
            ],
            None,
        );
        let waited = waited.unwrap();
        assert!(
            waited >= secs(19.0) && waited < secs(19.0) + DEVICE_READ_EVERY * 2 + secs(0.5),
            "{waited:?}"
        );
        // No monitor, then a monitor arrives before 10 s.
        let (status, _) = run(
            vec![(secs(0.0), Some(DeviceState::NoMonitor))],
            Some(secs(8.0)),
        );
        assert_eq!(status, VddStatus::Active);
    }

    /// A 0.3.2 log and the 0.3.1 field data: the display never attaches,
    /// the iPad sends its goodbye at 10 s, and USB dials again 1 s later.
    /// Here no transport step restarts the pipeline while the display
    /// starts, so the running generation keeps mirroring to the iPad, with
    /// an Enable task far slower than the iPad's whole timeout. The start is
    /// not cancelled by the goodbye, ends in one Enable and one Disable, and
    /// every later connection mirrors without touching the driver.
    #[test]
    fn a_display_that_never_attaches_mirrors_at_once_and_never_loops() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Attach);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Attaching);

        let steps = RefCell::new(Vec::new());
        let (goodbye, redial) = (Once::at(IPAD_TIMEOUT), Once::at(IPAD_TIMEOUT + secs(1.0)));
        let on_sleep = |elapsed: Duration| {
            goodbye.run(elapsed, || disconnect(&shared));
            redial.run(elapsed, || connect_viewer(&shared));
            steps.borrow_mut().push(next_step(&shared, start + elapsed));
        };
        let driver = FakeDriver::new(secs(8.0), None, &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);

        assert!(goodbye.done.get() && redial.done.get());
        assert!(
            steps.borrow().iter().all(|step| *step == Step::Nothing),
            "no restart while the display starts"
        );
        let toggles = driver.toggles.borrow().clone();
        assert_eq!(toggles.len(), 2, "{toggles:?}");
        assert_eq!(toggles[0], (secs(8.0), true));
        let waited = toggles[1].0 - toggles[0].0;
        assert!(
            !toggles[1].1 && waited >= ATTACH_TIMEOUT && waited < ATTACH_TIMEOUT + secs(1.0),
            "{toggles:?}"
        );
        assert!(driver
            .calls()
            .contains(&Call::Report(Failure::AttachTimeout)));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert_eq!(remembered_failure(&shared), Some("attach_timeout"));

        // Reconnects for the next minute stay on the mirror.
        for second in 0..60 {
            disconnect(&shared);
            connect_viewer(&shared);
            let now = driver.now() + Duration::from_secs(second);
            assert_eq!(next_step(&shared, now), Step::Nothing);
        }
        // Try again starts it once more at the next tick.
        shared.retry_second_screen();
        assert_eq!(next_step(&shared, driver.now()), Step::Attach);
    }

    #[test]
    fn the_stream_moves_to_the_second_screen_once_it_attaches() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let steps = RefCell::new(Vec::new());
        let on_sleep = |_| steps.borrow_mut().push(next_step(&shared, Instant::now()));
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert!(steps.borrow().iter().all(|step| *step == Step::Nothing));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert_eq!(shared.vdd_output.lock().as_deref(), Some("virtual"));
        assert_eq!(driver.toggles.borrow().len(), 1);
        let now = driver.now();
        assert_eq!(next_step(&shared, now), Step::Switch);
        assert_eq!(next_step(&shared, now), Step::Nothing, "one switch");
    }

    /// A display that attaches 25 s after its Enable, past 0.3.2's 10 s
    /// wait: the iPad mirrors throughout, then the stream moves onto it.
    #[test]
    fn a_display_that_attaches_after_25_s_still_becomes_the_second_screen() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Attach);
        let steps = RefCell::new(Vec::new());
        let on_sleep =
            |elapsed: Duration| steps.borrow_mut().push(next_step(&shared, start + elapsed));
        let driver = FakeDriver::new(secs(3.0), Some(secs(25.0)), &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert!(steps.borrow().iter().all(|step| *step == Step::Nothing));
        assert_eq!(driver.calls(), [Call::Prepare, Call::Enable, Call::Settle]);
        assert!(driver.elapsed.get() < secs(28.0) + secs(0.2));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert_eq!(remembered_failure(&shared), None);
        assert_eq!(next_step(&shared, driver.now()), Step::Switch);
    }

    /// Late in the 30 s wait, a mode change still ends the start at the
    /// next poll and turns the display off, the gap since the Enable long
    /// past, and quitting ends it leaving the Disable to the quit. Neither
    /// records a failure.
    #[test]
    fn a_mode_change_or_a_quit_late_in_the_wait_ends_it_at_once() {
        for quit in [false, true] {
            let shared = second_screen_selected();
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
            let at = secs(3.0 + 25.0);
            let end = Once::at(at);
            let on_sleep = |elapsed: Duration| {
                end.run(elapsed, || {
                    if quit {
                        shared.vdd_worker.queue.lock().quitting = true;
                    } else {
                        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
                    }
                })
            };
            let driver = FakeDriver::new(secs(3.0), None, &on_sleep);
            attach(&shared, &driver, ATTACH_TIMEOUT);
            assert!(end.done.get());
            let toggles = driver.toggles.borrow().clone();
            assert_eq!(toggles[0], (secs(3.0), true));
            if quit {
                assert_eq!(toggles.len(), 1, "the quit turns it off: {toggles:?}");
                assert!(driver.elapsed.get() < at + secs(0.2));
            } else {
                assert_eq!(toggles.len(), 2, "{toggles:?}");
                assert!(
                    !toggles[1].1 && toggles[1].0 < at + secs(0.2),
                    "{toggles:?}"
                );
            }
            assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
            assert_eq!(remembered_failure(&shared), None);
        }
    }

    /// The iPad left 5 s into a start whose display attached at 28 s: the
    /// display stays on for one grace period from the attach, in case the
    /// iPad comes back, then a single Release turns it off.
    #[test]
    fn a_viewer_gone_during_a_long_start_is_released_a_grace_period_after_the_attach() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Attach);
        let goodbye = Once::at(secs(5.0));
        let steps = RefCell::new(Vec::new());
        let on_sleep = |elapsed: Duration| {
            goodbye.run(elapsed, || disconnect(&shared));
            steps.borrow_mut().push(next_step(&shared, start + elapsed));
        };
        let driver = FakeDriver::new(secs(3.0), Some(secs(25.0)), &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert!(goodbye.done.get());
        assert!(steps.borrow().iter().all(|step| *step == Step::Nothing));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        let attached = start + driver.elapsed.get();
        assert_eq!(next_step(&shared, attached), Step::Nothing);
        assert_eq!(
            next_step(&shared, attached + RELEASE_GRACE - secs(0.25)),
            Step::Nothing
        );
        assert_eq!(next_step(&shared, attached + RELEASE_GRACE), Step::Release);
    }

    #[test]
    fn a_quick_reconnect_keeps_the_second_screen_and_a_long_absence_releases_it() {
        let shared = second_screen_selected();
        *shared.vdd_status.lock() = VddStatus::Active;
        connect_viewer(&shared);
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Nothing);

        disconnect(&shared);
        let mut elapsed = Duration::ZERO;
        while elapsed < secs(9.9) {
            assert_eq!(next_step(&shared, start + elapsed), Step::Nothing);
            assert!(shared.second_screen.lock().keep_without_viewer());
            elapsed += secs(0.25);
        }
        // The iPad comes back within the grace period, then leaves again.
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, start + elapsed), Step::Nothing);
        disconnect(&shared);
        let left = start + elapsed + secs(0.25);
        assert_eq!(next_step(&shared, left), Step::Nothing);
        assert_eq!(
            next_step(&shared, left + RELEASE_GRACE - secs(0.25)),
            Step::Nothing
        );
        assert_eq!(next_step(&shared, left + RELEASE_GRACE), Step::Release);
        assert!(!shared.second_screen.lock().keep_without_viewer());
        assert_eq!(
            next_step(&shared, left + RELEASE_GRACE + secs(1.0)),
            Step::Nothing,
            "one release"
        );
    }

    /// A device that shows only its buttons sees no screen: the second screen
    /// goes as if nobody were connected, a grace period after the switch. A
    /// shorter look at the buttons leaves it on.
    #[test]
    fn a_device_with_nothing_but_buttons_does_not_keep_the_second_screen() {
        let shared = second_screen_selected();
        *shared.vdd_status.lock() = VddStatus::Active;
        connect_viewer(&shared);
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Nothing);

        // A short look at the buttons, and back.
        connect_buttons(&shared, 0);
        let back = start + RELEASE_GRACE - secs(0.25);
        assert_eq!(next_step(&shared, start), Step::Nothing);
        assert_eq!(next_step(&shared, back), Step::Nothing);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, back), Step::Nothing);

        // The buttons stay.
        connect_buttons(&shared, 0);
        let left = back + secs(1.0);
        assert_eq!(next_step(&shared, left), Step::Nothing);
        assert_eq!(
            next_step(&shared, left + RELEASE_GRACE - secs(0.25)),
            Step::Nothing
        );
        assert_eq!(next_step(&shared, left + RELEASE_GRACE), Step::Release);
        // Nor do they bring it back.
        *shared.vdd_status.lock() = VddStatus::WaitingForClient;
        assert_eq!(
            next_step(&shared, left + RELEASE_GRACE + secs(60.0)),
            Step::Nothing
        );
    }

    /// Its connecting is no reason to try a failed second screen again, nor
    /// to look at one that is still on.
    #[test]
    fn buttons_that_connect_leave_the_second_screen_alone() {
        let shared = second_screen_selected();
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        note_attached(&shared, "virtual".into());
        disconnect(&shared);
        connect_buttons(&shared, 2);
        note_connected(&shared, Instant::now());
        assert!(!shared.second_screen.lock().kept_met);
    }

    struct HoldConfig;

    impl crate::transport::session::ConfigSource for HoldConfig {
        fn stream_config(&self) -> eternal_wire::v2::control::StreamConfig {
            eternal_wire::v2::control::StreamConfig {
                stream_epoch: 1,
                width: 640,
                height: 360,
                fps: 60,
                codec: 0,
                flags: 0,
                bitrate_bps: 15_000_000,
            }
        }
        fn host_name(&self) -> String {
            "TEST".into()
        }
    }

    fn viewer_reports(shared: &SharedControl) -> impl Fn(Instant) + '_ {
        use eternal_wire::v2::control::{ControlMessage, ReceiverReport};
        let (id, peer) = {
            let session = shared.session.lock();
            (session.session_id().unwrap(), session.peer().unwrap())
        };
        move |at| {
            let report = ControlMessage::ReceiverReport(ReceiverReport {
                frames_complete: 30,
                ..ReceiverReport::default()
            });
            shared
                .session
                .lock()
                .handle_control(peer, id, report, &HoldConfig, at);
        }
    }

    /// An iPad that had a picture and goes silent keeps its session, on
    /// hold, for longer than the liveness timeout, but the display it
    /// watched still goes one grace period after the hold starts: 13 s
    /// after its last packet, as when the session ended at the timeout. A
    /// packet during the hold starts the count again.
    #[test]
    fn a_held_session_releases_the_display_13_s_after_its_last_packet() {
        use crate::transport::session::LIVENESS_TIMEOUT;
        for heard_at in [None, Some(secs(7.0))] {
            let shared = second_screen_selected();
            *shared.vdd_status.lock() = VddStatus::Active;
            connect_viewer(&shared);
            let start = Instant::now();
            let hear = viewer_reports(&shared);
            hear(start);
            let mut released = Vec::new();
            let mut elapsed = Duration::ZERO;
            while elapsed <= secs(30.0) {
                let now = start + elapsed;
                if heard_at == Some(elapsed) {
                    hear(now);
                }
                shared.session.lock().tick(&HoldConfig, false, now);
                if next_step(&shared, now) == Step::Release {
                    released.push(elapsed);
                }
                elapsed += secs(0.25);
            }
            let last_packet = heard_at.unwrap_or_default();
            assert_eq!(
                released,
                [last_packet + LIVENESS_TIMEOUT + RELEASE_GRACE],
                "{heard_at:?}"
            );
        }
    }

    #[test]
    fn the_display_is_never_turned_on_within_the_gap_after_it_was_turned_off() {
        let shared = second_screen_selected();
        // The home page says so for as long as it is this app that waits.
        let waited = Cell::new(Duration::ZERO);
        let on_sleep = |now: Duration| {
            // At the very end it is still about to look at the time.
            if now != MIN_TOGGLE_GAP {
                assert_eq!(waits_on_purpose(&shared), now < MIN_TOGGLE_GAP, "{now:?}");
            }
            waited.set(now);
        };
        let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
        // The grace period ended and the next generation turned it off.
        shared.second_screen.lock().note_toggle(driver.now());
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, driver.now()), Step::Attach);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        let toggles = driver.toggles.borrow().clone();
        assert_eq!(toggles, vec![(MIN_TOGGLE_GAP + secs(3.0), true)]);
        assert!(waited.get() > secs(9.0));
        assert!(!waits_on_purpose(&shared));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
    }

    #[test]
    fn a_viewer_leaving_during_the_gap_leaves_the_display_off() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let goodbye = Once::at(secs(2.0));
        let on_sleep = |elapsed: Duration| goodbye.run(elapsed, || disconnect(&shared));
        let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
        shared.second_screen.lock().note_toggle(driver.now());
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert!(goodbye.done.get());
        assert!(driver.toggles.borrow().is_empty());
        assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
    }

    #[test]
    fn a_quit_before_the_enable_leaves_the_display_off() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        shared.stop();
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert!(driver.toggles.borrow().is_empty());
        assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
    }

    /// Review round 2, defect 5: Enable done at 3 s, Mirror chosen at 5 s.
    /// The Disable waited for nothing and came 2 s after the Enable; now it
    /// waits out the gap, like every change, while the mirror streams.
    #[test]
    fn a_mode_change_after_the_enable_turns_the_display_back_off() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let switch = Once::at(secs(5.0));
        let on_sleep = |elapsed: Duration| {
            switch.run(elapsed, || {
                *shared.capture_target.lock() = CaptureTarget::PrimaryAuto
            })
        };
        let driver = FakeDriver::new(secs(3.0), None, &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        let toggles = driver.toggles.borrow().clone();
        assert_eq!(
            toggles.iter().map(|(_, on)| *on).collect::<Vec<_>>(),
            [true, false]
        );
        assert_eq!(toggles[0].0, secs(3.0));
        assert!(toggles[1].0 - toggles[0].0 >= MIN_TOGGLE_GAP, "{toggles:?}");
        assert_eq!(*shared.vdd_output.lock(), None);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
        assert_eq!(next_step(&shared, driver.now()), Step::Nothing);
    }

    /// Review round 3, defect 1: Mirror chosen while the attached display's
    /// mode was being set. Mirror's capture generation found no display to
    /// turn off, and the start then recorded it as the active second screen.
    #[test]
    fn a_mode_change_while_the_mode_is_set_turns_the_display_back_off() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let mirror = Once::at(secs(4.0));
        let on_sleep = |elapsed: Duration| {
            mirror.run(elapsed, || {
                *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
                let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
                assert_eq!(
                    reconcile_virtual_display(&CaptureTarget::PrimaryAuto, &shared, generation),
                    Some(CaptureTarget::PrimaryAuto)
                );
            })
        };
        // Enable done at 3 s, attached at 3.5 s, the mode set by 6.5 s.
        let driver = FakeDriver {
            settle_takes: secs(3.0),
            ..FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep)
        };
        attach(&shared, &driver, ATTACH_TIMEOUT);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert!(mirror.done.get());
        assert!(driver.calls().contains(&Call::Settle));
        let toggles = driver.toggles.borrow().clone();
        assert_eq!(
            toggles.iter().map(|(_, on)| *on).collect::<Vec<_>>(),
            [true, false],
            "{toggles:?}"
        );
        assert!(toggles[1].0 - toggles[0].0 >= MIN_TOGGLE_GAP, "{toggles:?}");
        assert_eq!(*shared.vdd_output.lock(), None);
        assert_ne!(*shared.vdd_status.lock(), VddStatus::Active);
        assert_eq!(next_step(&shared, driver.now()), Step::Nothing);
    }

    /// Review round 1, defect 3: Mirror then Second screen again during the
    /// start, before any capture generation reconciled Mirror. The start must
    /// not stay claimed with nobody running it.
    #[test]
    fn a_mode_change_during_the_start_never_leaves_it_claimed() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), None, &on_sleep);
        // A change a moment ago: the start waits out the gap first.
        shared.second_screen.lock().note_toggle(driver.now());
        assert_eq!(next_step(&shared, driver.now()), Step::Attach);
        let mirror = Once::at(secs(2.0));
        let on_sleep = |elapsed: Duration| {
            mirror.run(elapsed, || {
                *shared.capture_target.lock() = CaptureTarget::PrimaryAuto
            })
        };
        let driver = FakeDriver {
            on_sleep: &on_sleep,
            ..driver
        };
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert!(mirror.done.get());
        assert!(driver.toggles.borrow().is_empty());
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
        assert_eq!(next_step(&shared, driver.now()), Step::Attach);
    }

    #[test]
    fn try_again_recovers_a_start_whose_thread_is_gone() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        // Its thread is running: Try again leaves it alone.
        shared.retry_second_screen();
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Attaching);
        // A claim with no thread behind it.
        shared.second_screen.lock().attaching = false;
        shared.retry_second_screen();
        assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
    }

    /// Review round 1, defect 1: the switch happened, then the capture
    /// generation streaming the display only ever timed out (or read the
    /// black placeholder). It goes back to the mirror, and stays there.
    #[test]
    fn a_second_screen_that_never_shows_an_image_goes_back_to_the_mirror() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        let mut elapsed = Duration::ZERO;
        while elapsed < PROVE_TIMEOUT {
            assert_eq!(next_step(&shared, start + elapsed), Step::Nothing);
            elapsed += secs(0.25);
        }
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("no_frames")
        );
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert_eq!(remembered_failure(&shared), Some("no_frames"));
        // Acquisition only timing out never sends the black placeholder.
        assert!(!super::super::keepalive_allowed(false, true));
        assert!(super::super::keepalive_allowed(false, false));
        assert!(super::super::keepalive_allowed(true, true));
        // Later connections mirror without touching the driver.
        for second in 1..30 {
            disconnect(&shared);
            connect_viewer(&shared);
            let now = start + PROVE_TIMEOUT + Duration::from_secs(second);
            assert_eq!(next_step(&shared, now), Step::Nothing);
        }
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::PrimaryAuto)
        );
    }

    /// The PC was locked, or its displays went off, while the second screen
    /// proved itself. The viewer stayed on the mirror for the rest of the app
    /// run, even after the user came back.
    #[test]
    fn a_second_screen_that_failed_while_the_desktop_was_away_is_tried_again_once_it_is_back() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        let shared = second_screen_selected();
        let away = Arc::new(AtomicBool::new(false));
        shared.second_screen.lock().fake_desktop_away = Some(away.clone());
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        away.store(true, Ordering::Relaxed);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("no_frames")
        );
        assert!(!shared.second_screen.lock().memory.saved());
        // Still away: the mirror stays, and the driver is left alone.
        let mut elapsed = PROVE_TIMEOUT;
        while elapsed < secs(60.0) {
            elapsed += secs(0.25);
            assert_eq!(next_step(&shared, start + elapsed), Step::Nothing);
        }
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        away.store(false, Ordering::Relaxed);
        let back = start + elapsed + DESKTOP_CHECK;
        assert_eq!(next_step(&shared, back), Step::Attach);
        assert_eq!(remembered_failure(&shared), None);
        // Once only: the next failure decides afresh.
        assert!(shared.second_screen.lock().retry_when_back.is_none());
    }

    /// A second screen proving itself, with a viewer and a fake desktop,
    /// whose capture then lost the desktop (`away` at that moment) and showed
    /// no picture. Returns the shared state, the fake desktop and when it
    /// fell back.
    fn fell_back_after_a_desktop_loss(
        away_at_loss: bool,
        away_at_failure: bool,
    ) -> (
        SharedControl,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        Instant,
    ) {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        let shared = second_screen_selected();
        let away = Arc::new(AtomicBool::new(false));
        shared.second_screen.lock().fake_desktop_away = Some(away.clone());
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        note_interruption_while(&shared, 7, away_at_loss);
        away.store(away_at_failure, Ordering::Relaxed);
        let failed = start + PROVE_TIMEOUT;
        assert_eq!(next_step(&shared, failed), Step::Fallback("no_frames"));
        (shared, away, failed)
    }

    /// Steps every quarter second from `from` for `span`, expecting nothing.
    fn nothing_for(shared: &SharedControl, from: Instant, span: Duration) -> Instant {
        let mut now = from;
        while now < from + span {
            now += secs(0.25);
            assert_eq!(next_step(shared, now), Step::Nothing, "{:?}", now - from);
        }
        now
    }

    /// Windows said a secure screen had the desktop 13 s after the second
    /// screen failed, having lost it: on 0.3.4 the app run stayed on the
    /// mirror until Try again. It is tried again once the desktop is back.
    #[test]
    fn a_lock_windows_reports_after_the_fallback_brings_the_second_screen_back() {
        let (shared, away, failed) = fell_back_after_a_desktop_loss(false, false);
        let locked = nothing_for(&shared, failed, secs(13.0));
        away.store(true, Ordering::Relaxed);
        // Locked: the mirror stays, and the driver is left alone.
        let unlocked = nothing_for(&shared, locked, secs(20.0));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        away.store(false, Ordering::Relaxed);
        assert_eq!(next_step(&shared, unlocked + DESKTOP_CHECK), Step::Attach);
        assert_eq!(remembered_failure(&shared), None);
        let state = shared.second_screen.lock();
        assert!(state.retry_when_back.is_none() && state.late_away_until.is_none());
    }

    /// Capture saying a secure screen holds the desktop counts as well, and
    /// the second screen waits until capture has the desktop again.
    #[test]
    fn a_secure_screen_capture_reports_after_the_fallback_brings_the_second_screen_back() {
        use crate::capture::recovery::CaptureBlock;
        let (shared, _away, failed) = fell_back_after_a_desktop_loss(false, false);
        let blocked = nothing_for(&shared, failed, secs(13.0));
        *shared.capture_block.lock() = Some(CaptureBlock::SecureDesktop);
        let resumed = nothing_for(&shared, blocked, secs(10.0));
        *shared.capture_block.lock() = None;
        assert_eq!(next_step(&shared, resumed + DESKTOP_CHECK), Step::Attach);
    }

    /// A loss while the desktop was away, back by the failure (Windows said
    /// so before the fallback): tried again at once.
    #[test]
    fn a_loss_while_the_desktop_was_away_is_tried_again_once_it_is_back() {
        let (shared, _away, failed) = fell_back_after_a_desktop_loss(true, false);
        assert_eq!(next_step(&shared, failed + secs(0.25)), Step::Attach);
    }

    /// Away at the failure itself: #207's retry, unchanged.
    #[test]
    fn a_failure_while_the_desktop_is_away_still_waits_for_it() {
        let (shared, away, failed) = fell_back_after_a_desktop_loss(false, true);
        let back = nothing_for(&shared, failed, secs(20.0));
        away.store(false, Ordering::Relaxed);
        assert_eq!(next_step(&shared, back + DESKTOP_CHECK), Step::Attach);
    }

    /// No secure screen, or one only after the window: the mirror stays
    /// until Try again, as before.
    #[test]
    fn a_desktop_loss_with_no_lock_is_not_tried_again() {
        let (shared, away, failed) = fell_back_after_a_desktop_loss(false, false);
        let later = nothing_for(&shared, failed, LATE_AWAY_WINDOW + secs(1.0));
        away.store(true, Ordering::Relaxed);
        let back = nothing_for(&shared, later, secs(5.0));
        away.store(false, Ordering::Relaxed);
        nothing_for(&shared, back, secs(30.0));
        assert_eq!(remembered_failure(&shared), Some("no_frames"));
    }

    /// One retry per lock: a retried second screen that fails the same way
    /// with no new lock stays on the mirror.
    #[test]
    fn a_late_lock_brings_the_second_screen_back_once() {
        let (shared, away, failed) = fell_back_after_a_desktop_loss(false, false);
        away.store(true, Ordering::Relaxed);
        let locked = nothing_for(&shared, failed, secs(2.0));
        away.store(false, Ordering::Relaxed);
        let retry = locked + DESKTOP_CHECK;
        assert_eq!(next_step(&shared, retry), Step::Attach);
        note_attached(&shared, "virtual".into());
        assert_eq!(next_step(&shared, retry), Step::Switch);
        start_proving(&shared, 8, retry);
        note_interruption_while(&shared, 8, false);
        let failed_again = retry + PROVE_TIMEOUT;
        assert_eq!(
            next_step(&shared, failed_again),
            Step::Fallback("no_frames")
        );
        nothing_for(&shared, failed_again, LATE_AWAY_WINDOW + secs(5.0));
    }

    /// A driver call that didn't return, or a display that keeps dropping
    /// out, is not a desktop transition: a lock afterwards changes nothing.
    #[test]
    fn a_driver_failure_is_not_tried_again_after_a_lock() {
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;
        let shared = second_screen_selected();
        let away = Arc::new(AtomicBool::new(false));
        shared.second_screen.lock().fake_desktop_away = Some(away.clone());
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        note_interruption_while(&shared, 7, false);
        let _call = driver_call(&shared, 7);
        let failed = start + PROVE_TIMEOUT;
        assert_eq!(next_step(&shared, failed), Step::Fallback("no_frames"));
        away.store(true, Ordering::Relaxed);
        let back = nothing_for(&shared, failed, secs(5.0));
        away.store(false, Ordering::Relaxed);
        nothing_for(&shared, back, secs(10.0));
        assert!(shared.second_screen.lock().late_away_until.is_none());
    }

    /// A proof that lost the desktop while the user was there is excused
    /// too, but tried again only at Try again: retrying at once could turn
    /// a display that keeps dropping out on and off forever.
    #[test]
    fn an_interrupted_proof_with_the_desktop_there_is_not_tried_again_by_itself() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        note_interruption_while(&shared, 7, false);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("no_frames")
        );
        for second in 1..60 {
            let now = start + PROVE_TIMEOUT + Duration::from_secs(second);
            assert_eq!(next_step(&shared, now), Step::Nothing);
        }
        assert_eq!(remembered_failure(&shared), Some("no_frames"));
    }

    #[test]
    fn a_duplication_error_on_the_second_screen_goes_back_to_the_mirror_at_once() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        // An older generation's error is not this display's.
        note_capture_error(&shared, 6);
        assert_eq!(next_step(&shared, start), Step::Nothing);
        // DuplicateOutput returned DXGI_ERROR_UNSUPPORTED.
        note_capture_error(&shared, 7);
        assert_eq!(
            next_step(&shared, start),
            Step::Fallback("duplication_failed")
        );
        assert_eq!(remembered_failure(&shared), Some("duplication_failed"));
    }

    /// Review r2 of #205 (P1): a second screen that showed no new image for
    /// a while after its duplication came back is opened again by the stage.
    /// Reconciling it again started a new proof: the watchdog skipped its
    /// missing-frame check while the display proved itself, and 5 s later
    /// the proof failed back to the mirror. In the generation that proved
    /// it, it stays proven, so the watchdog judges a display gone dark.
    #[test]
    fn a_recovery_reopen_does_not_prove_a_proven_second_screen_again() {
        use std::sync::atomic::Ordering::Relaxed;
        let dir = std::env::temp_dir().join(format!(
            "eternal-capture-recovery-proven-{}",
            std::process::id()
        ));
        let shared = second_screen_selected();
        let display = fake::FakeDisplay::new(Some(Duration::ZERO), secs(10.0));
        display.install(&shared, &dir, std::time::SystemTime::now());
        assert!(Driver::set_enabled(&display, true));
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        let streamed = Some(CaptureTarget::Output("virtual".into()));
        let reconcile =
            || reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation);
        assert_eq!(reconcile(), streamed);
        assert!(proving(&shared));
        note_image(&shared, generation);
        assert!(!proving(&shared));
        // The loop ended with a reopen; the stage reconciles again.
        assert_eq!(reconcile(), streamed);
        assert!(!proving(&shared), "proven in this generation");
        // Nothing comes from it: the watchdog restarts the pipeline.
        let mut machine = crate::supervisor::Machine::new(1);
        let now_ms = 100_000;
        shared.hb_capture_loop_ms.store(now_ms, Relaxed);
        shared.hb_capture_frame_ms.store(now_ms - 5_100, Relaxed);
        shared.hb_encode_frame_ms.store(now_ms - 5_100, Relaxed);
        let reason = crate::supervisor::wedge_reason_at(&shared, &mut machine, now_ms);
        assert!(
            reason
                .as_deref()
                .is_some_and(|reason| reason.starts_with("no captured frame")),
            "{reason:?}"
        );
        // The next generation, after that restart, proves it again; so does
        // a display attached anew.
        start_proving(&shared, generation.wrapping_add(1), Instant::now());
        assert!(proving(&shared));
        note_attached(&shared, "virtual".into());
        assert_eq!(reconcile(), streamed);
        assert!(proving(&shared));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A second screen on the fake display, streamed and proven in the
    /// current generation. Returns the display, its memory folder and the
    /// generation.
    fn proven_fake_second_screen(
        shared: &SharedControl,
        label: &str,
    ) -> (fake::FakeDisplay, std::path::PathBuf, u64) {
        let dir = std::env::temp_dir().join(format!(
            "eternal-capture-recovery-{label}-{}",
            std::process::id()
        ));
        let display = fake::FakeDisplay::new(Some(Duration::ZERO), secs(10.0));
        display.install(shared, &dir, std::time::SystemTime::now());
        assert!(Driver::set_enabled(&display, true));
        connect_viewer(shared);
        note_attached(shared, "virtual".into());
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, shared, generation),
            Some(CaptureTarget::Output("virtual".into()))
        );
        assert!(proving(shared));
        note_image(shared, generation);
        assert!(!proving(shared));
        (display, dir, generation)
    }

    /// Review r3 of #205: the virtual display came back under the same name
    /// on another adapter, and capture reopened it. Reconciling matched it by
    /// name, and the new display skipped its proof: dark, it would have cost
    /// a watchdog restart. Another adapter is another display.
    #[test]
    fn a_virtual_display_back_on_another_adapter_proves_itself_again() {
        let shared = second_screen_selected();
        let (display, dir, generation) = proven_fake_second_screen(&shared, "moved-luid");
        display.move_virtual_display(true);
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::Output("virtual".into()))
        );
        assert!(proving(&shared), "same name, another adapter");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stop came while capture listed the displays. It starts no proof: the
    /// next stream's second screen would take over its deadline.
    #[test]
    fn a_capture_stopped_while_listing_the_displays_starts_no_proof() {
        let shared = second_screen_selected();
        let (display, dir, generation) = proven_fake_second_screen(&shared, "stopped-listing");
        display.move_virtual_display(true);
        let running = shared.running.clone();
        display.while_listing(move || running.store(false, Ordering::SeqCst));
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            None
        );
        assert!(!shared.running.load(Ordering::SeqCst), "never listed");
        assert!(!proving(&shared));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The driver answered a listing only after its pipeline was replaced.
    /// It says nothing about the second screen the next one streams.
    #[test]
    fn a_late_listing_leaves_the_next_streams_proof() {
        let shared = second_screen_selected();
        let (display, dir, _) = proven_fake_second_screen(&shared, "late-listing");
        display.move_virtual_display(true);
        let live = Publisher::live(&shared);
        super::super::listing::outputs_for(live.replaced());
        assert!(shared.second_screen.lock().proven.is_some());
        super::super::listing::outputs_for(live);
        assert!(shared.second_screen.lock().proven.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stop marks the stats before it turns `running` off, so a capture may
    /// still get past its first check. The second screen's status is then no
    /// longer its to write.
    #[test]
    fn a_stopped_capture_leaves_the_second_screens_status() {
        for (target, status) in [
            (CaptureTarget::VirtualExtended, VddStatus::Inactive),
            (CaptureTarget::PrimaryAuto, VddStatus::WaitingForClient),
        ] {
            let shared = second_screen_selected();
            *shared.vdd_status.lock() = status;
            let stopped = Publisher::live(&shared);
            stopped.stats.lock().mark_pipeline_stopped();
            assert_eq!(
                crate::capture::reconcile_virtual_display(&target, stopped),
                None,
                "{target:?}"
            );
            assert_eq!(*shared.vdd_status.lock(), status, "{target:?}");
        }
    }

    /// Review r3 of #205: the virtual display left the desktop and came back
    /// within one generation, without a new attachment from the worker. Seen
    /// gone by the reconciliation, or by capture's check of its output, it
    /// proves itself again when it is back.
    #[test]
    fn a_virtual_display_detached_and_back_proves_itself_again() {
        // The reconciliation sees it gone.
        let shared = second_screen_selected();
        let (display, dir, generation) = proven_fake_second_screen(&shared, "detached");
        assert!(Driver::set_enabled(&display, false));
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::PrimaryAuto)
        );
        assert!(Driver::set_enabled(&display, true));
        *shared.vdd_status.lock() = VddStatus::Active;
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::Output("virtual".into()))
        );
        assert!(proving(&shared), "back after a detach");
        let _ = std::fs::remove_dir_all(&dir);

        // Capture's check of the duplicated output sees it off the desktop.
        let shared = second_screen_selected();
        let (_display, dir, generation) = proven_fake_second_screen(&shared, "detached-capture");
        note_detached(Publisher::live(&shared));
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::Output("virtual".into()))
        );
        assert!(proving(&shared), "back after a detach capture saw");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review r4 of #205: capture's own description of the output still said
    /// attached, a re-creation failed, and the listing that followed found
    /// the virtual display gone. The proof was kept, so the same display back
    /// before the next reconciliation inherited it. A listing without the
    /// output as it was clears the proof; one with it keeps the proof.
    #[test]
    fn a_listing_without_the_output_makes_it_prove_itself_again() {
        let shared = second_screen_selected();
        let (display, dir, generation) = proven_fake_second_screen(&shared, "listing");
        let target = CaptureTarget::Output("virtual".into());
        let streamed = Some(target.clone());
        let current = super::super::listing::outputs(&shared)
            .into_iter()
            .find(|output| output.device_name == "virtual")
            .unwrap();
        // The output is still there as it was: no move, and the proof stays.
        let listed = super::super::listing::outputs(&shared);
        assert!(!super::super::target_moved(&listed, &target, &current));
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            streamed
        );
        assert!(!proving(&shared), "the same output, still attached");
        // The listing finds it gone; it is back, the same, before the stage
        // reconciles again.
        assert!(Driver::set_enabled(&display, false));
        let listed = super::super::listing::outputs(&shared);
        assert!(super::super::target_moved(&listed, &target, &current));
        assert!(Driver::set_enabled(&display, true));
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            streamed
        );
        assert!(proving(&shared), "back after the listing saw it gone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review r5 of #205: reconciliation saw the proven display attached, the
    /// reopen's first listing saw no output at all (no_output_listed), and
    /// the same display was back before the next reconciliation. Neither
    /// that path nor the stage's error handling cleared the proof. Every
    /// listing goes through the judge now: the one capture opens from, the
    /// no-display wait's, and the driver's.
    #[test]
    fn a_reopen_listing_with_no_outputs_makes_it_prove_itself_again() {
        // What the reopen's DXGI listing hands the judge: nothing attached.
        let shared = second_screen_selected();
        let (_display, dir, generation) = proven_fake_second_screen(&shared, "no-outputs");
        observe_listing(&shared, &[]);
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::Output("virtual".into()))
        );
        assert!(proving(&shared), "back after a listing with no outputs");
        let _ = std::fs::remove_dir_all(&dir);

        // Each listing entry point, with the display gone while it lists.
        type Look = fn(&SharedControl);
        let looks: [(&str, Look); 2] = [
            ("outputs", |shared| {
                super::super::listing::outputs(shared);
            }),
            ("any_attached", |shared| {
                super::super::listing::any_attached(shared);
            }),
        ];
        for (name, look) in looks {
            let shared = second_screen_selected();
            let (display, dir, generation) = proven_fake_second_screen(&shared, name);
            assert!(Driver::set_enabled(&display, false));
            look(&shared);
            assert!(Driver::set_enabled(&display, true));
            assert_eq!(
                reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
                Some(CaptureTarget::Output("virtual".into())),
                "{name}"
            );
            assert!(proving(&shared), "{name}: back before reconciling");
            let _ = std::fs::remove_dir_all(&dir);
        }

        // The worker's listing through its driver.
        let shared = second_screen_selected();
        let (display, dir, generation) = proven_fake_second_screen(&shared, "worker");
        assert!(Driver::set_enabled(&display, false));
        listed(&shared, &display);
        assert!(Driver::set_enabled(&display, true));
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::Output("virtual".into()))
        );
        assert!(proving(&shared), "worker: back before reconciling");
        let _ = std::fs::remove_dir_all(&dir);

        // A listing that still shows it keeps the proof, whichever lists.
        let shared = second_screen_selected();
        let (display, dir, generation) = proven_fake_second_screen(&shared, "kept");
        super::super::listing::outputs(&shared);
        super::super::listing::any_attached(&shared);
        listed(&shared, &display);
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::Output("virtual".into()))
        );
        assert!(!proving(&shared), "still attached throughout");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review r3 of #205: the same output reopened in the generation that
    /// proved it keeps its proof, so a display gone dark reaches the
    /// watchdog (see the test above for the restart itself).
    #[test]
    fn a_reopen_of_the_same_output_keeps_its_proof() {
        let shared = second_screen_selected();
        let (_display, dir, generation) = proven_fake_second_screen(&shared, "same-output");
        for _ in 0..3 {
            assert_eq!(
                reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
                Some(CaptureTarget::Output("virtual".into()))
            );
            assert!(!proving(&shared));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review r2 of #205 (P2): a display that moved during the first proof
    /// ends the capture loop with a reopen, and the stage noted it as a
    /// capture error: the proof failed, and the second screen went back to
    /// the mirror at once. A reopen keeps the proof, its deadline and the
    /// interruption.
    #[test]
    fn a_reopen_during_the_first_proof_keeps_it_going() {
        let start = Instant::now();
        let shared = second_screen_selected();
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        let reopen = crate::capture::recovery::Reopen {
            detail: "the display layout changed".into(),
        };
        super::super::note_stage_error(&shared, 7, &reopen);
        let proving = shared.second_screen.lock().proving.unwrap();
        assert!(proving.interrupted && !proving.capture_failed);
        assert_eq!(proving.since, start);
        assert_eq!(next_step(&shared, start + secs(4.9)), Step::Nothing);
        // Any other capture error still ends the proof at once.
        let failed = std::io::Error::other("DuplicateOutput failed");
        super::super::note_stage_error(&shared, 7, &failed);
        assert_eq!(
            next_step(&shared, start + secs(4.9)),
            Step::Fallback("duplication_failed")
        );
    }

    #[test]
    fn a_second_screen_that_shows_an_image_stays() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        note_image(&shared, 6);
        note_image(&shared, 7);
        note_capture_error(&shared, 7);
        for second in 0..60 {
            let now = start + Duration::from_secs(second);
            assert_eq!(next_step(&shared, now), Step::Nothing);
        }
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
    }

    #[test]
    fn a_fallback_turns_the_display_off_after_the_gap() {
        let shared = second_screen_selected();
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
        note_attached(&shared, "virtual".into());
        shared.second_screen.lock().note_toggle(driver.now());
        *shared.vdd_status.lock() = VddStatus::Failed;
        release(&shared, &driver);
        assert_eq!(*driver.toggles.borrow(), vec![(MIN_TOGGLE_GAP, false)]);
        assert_eq!(*shared.vdd_output.lock(), None);
        // A second request finds nothing left to turn off.
        release(&shared, &driver);
        assert_eq!(driver.toggles.borrow().len(), 1);
    }

    /// Review round 1, defect 2: no capture generation may wait for the
    /// driver, whatever the status, the mode or the viewer. Before, a
    /// generation that read `WaitingForClient` (Try again had just reset it)
    /// waited for the lock behind the attach thread's whole Enable.
    #[test]
    fn mirror_startup_never_waits_for_the_driver_lock() {
        let shared = second_screen_selected();
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        // What a slow Enable on the worker holds.
        let _held = shared.vdd_worker.enable.lock();
        for target in [
            CaptureTarget::VirtualExtended,
            CaptureTarget::PrimaryAuto,
            CaptureTarget::Output("physical".into()),
        ] {
            for status in [
                VddStatus::Inactive,
                VddStatus::WaitingForClient,
                VddStatus::Attaching,
                VddStatus::Active,
                VddStatus::Failed,
                VddStatus::TaskFailed,
            ] {
                for connected in [false, true] {
                    if connected != shared.client_connected() {
                        if connected {
                            connect_viewer(&shared);
                        } else {
                            disconnect(&shared);
                        }
                    }
                    *shared.vdd_status.lock() = status;
                    let (done, finished) = std::sync::mpsc::channel();
                    let worker = shared.clone();
                    let target = target.clone();
                    std::thread::spawn(move || {
                        let _ = done.send(reconcile_virtual_display(&target, &worker, generation));
                    });
                    let chosen = finished
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap_or_else(|_| panic!("{status:?} connected={connected} waited"));
                    assert!(chosen.is_some(), "{status:?}");
                }
            }
        }
    }

    /// The same, with the real attach thread: Try again after a failure, its
    /// thread blocked in a slow Enable, and a new capture generation.
    #[test]
    fn try_again_during_a_slow_enable_still_mirrors_at_once() {
        /// Blocks in Enable until released, on a paused clock otherwise.
        struct SlowEnable {
            entered: std::sync::mpsc::SyncSender<()>,
            release: std::sync::mpsc::Receiver<()>,
            start: Instant,
            elapsed: Cell<Duration>,
        }
        impl Driver for SlowEnable {
            fn outputs(&self) -> Vec<OutputInfo> {
                vec![output("primary", true)]
            }
            fn prepare(&self, _: &[OutputInfo]) {}
            fn set_enabled(&self, enabled: bool) -> bool {
                if enabled {
                    let _ = self.entered.send(());
                    let _ = self.release.recv();
                }
                true
            }
            fn now(&self) -> Instant {
                self.start + self.elapsed.get()
            }
            fn sleep(&self, duration: Duration) {
                self.elapsed.set(self.elapsed.get() + duration);
            }
        }
        let shared = second_screen_selected();
        connect_viewer(&shared);
        *shared.vdd_status.lock() = VddStatus::Failed;
        shared.retry_second_screen();
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let (entered_tx, entered) = std::sync::mpsc::sync_channel(1);
        let (release, release_rx) = std::sync::mpsc::channel();
        let worker = shared.clone();
        let attach_thread = std::thread::spawn(move || {
            let driver = SlowEnable {
                entered: entered_tx,
                release: release_rx,
                start: Instant::now(),
                elapsed: Cell::new(Duration::ZERO),
            };
            attach(&worker, &driver, Duration::ZERO);
        });
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        let (done, finished) = std::sync::mpsc::channel();
        let capture = shared.clone();
        std::thread::spawn(move || {
            let _ = done.send(reconcile_virtual_display(
                &CaptureTarget::VirtualExtended,
                &capture,
                generation,
            ));
        });
        assert_eq!(
            finished.recv_timeout(Duration::from_secs(2)).unwrap(),
            Some(CaptureTarget::PrimaryAuto)
        );
        release.send(()).unwrap();
        attach_thread.join().unwrap();
        // No output ever appeared: the start failed and is remembered.
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
    }

    /// Review round 2, defect 1: the generation streaming the second screen
    /// was replaced before the transport's tick ended its proof (by the
    /// watchdog, or a capture error that ended the stage). The new generation
    /// started the 5 s over and forgot the capture error.
    #[test]
    fn a_restart_keeps_the_proof_deadline_and_its_capture_error() {
        let start = Instant::now();
        let shared = second_screen_selected();
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        start_proving(&shared, 8, start + secs(4.0));
        assert_eq!(next_step(&shared, start + secs(4.9)), Step::Nothing);
        assert_eq!(
            next_step(&shared, start + PROVE_TIMEOUT),
            Step::Fallback("no_frames")
        );

        let shared = second_screen_selected();
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        note_capture_error(&shared, 7);
        start_proving(&shared, 8, start + secs(1.0));
        assert_eq!(
            next_step(&shared, start + secs(1.0)),
            Step::Fallback("duplication_failed")
        );
    }

    /// Review round 2, defect 1: nothing is sent from the second screen
    /// before its first image, so the watchdog's 5 s without a frame came
    /// before the proof's own deadline and restarted the pipeline.
    #[test]
    fn the_watchdog_leaves_a_second_screen_proving_itself_alone() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        let mut machine = crate::supervisor::Machine::new(1);
        let now_ms = 100_000;
        shared.hb_capture_loop_ms.store(now_ms, Ordering::Relaxed);
        shared
            .hb_capture_frame_ms
            .store(now_ms - 5_500, Ordering::Relaxed);
        shared
            .hb_encode_frame_ms
            .store(now_ms - 5_500, Ordering::Relaxed);
        note_attached(&shared, "virtual".into());
        start_proving(&shared, 7, Instant::now());
        assert_eq!(
            crate::supervisor::wedge_reason_at(&shared, &mut machine, now_ms),
            None
        );
        // After its first image a stalled second screen is a wedge again.
        note_image(&shared, 7);
        assert!(crate::supervisor::wedge_reason_at(&shared, &mut machine, now_ms).is_some());
    }

    /// Review round 2, defect 1: when no tick ended the proof before the
    /// restart, the next capture generation does, before anything else.
    #[test]
    fn the_next_capture_generation_ends_a_second_screen_that_failed() {
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        let previous = generation.wrapping_sub(1);
        let long_ago = Instant::now().checked_sub(secs(6.0)).unwrap();
        for (failed_at, capture_error, reason) in [
            (Instant::now(), true, "duplication_failed"),
            (long_ago, false, "no_frames"),
        ] {
            let shared = second_screen_selected();
            connect_viewer(&shared);
            note_attached(&shared, "virtual".into());
            assert_eq!(next_step(&shared, failed_at), Step::Switch);
            start_proving(&shared, previous, failed_at);
            if capture_error {
                note_capture_error(&shared, previous);
            }
            assert_eq!(
                reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
                Some(CaptureTarget::PrimaryAuto)
            );
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
            assert_eq!(remembered_failure(&shared), Some(reason));
            assert!(!proving(&shared));
            // The display is turned off, and the tick finds nothing to do.
            let on_sleep = |_| {};
            let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            assert_eq!(*driver.toggles.borrow(), vec![(Duration::ZERO, false)]);
            // The snapshot is taken while the display is still on.
            assert_eq!(
                driver.calls(),
                [Call::Report(Failure::Unproven(reason)), Call::Disable]
            );
            assert_eq!(next_step(&shared, Instant::now()), Step::Nothing);
        }
    }

    /// Review round 2, defect 2: the proof was noted before the readback, so
    /// a frame that never reached the encoder counted, and the capture error
    /// that followed found no proof left to fail.
    #[test]
    fn only_an_image_read_back_proves_the_second_screen() {
        use crate::capture::read_back_image;
        let start = Instant::now();
        let shared = second_screen_selected();
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        let mut seen_image = false;
        // The texture could not be cast: nothing for the encoder.
        assert_eq!(
            read_back_image(&shared, 7, &mut seen_image, || Ok::<Option<u8>, &str>(None)),
            Ok(None)
        );
        // Map failed.
        assert_eq!(
            read_back_image(&shared, 7, &mut seen_image, || Err::<Option<u8>, _>("map")),
            Err("map")
        );
        assert!(proving(&shared) && !seen_image);
        note_capture_error(&shared, 7);
        assert_eq!(
            next_step(&shared, start),
            Step::Fallback("duplication_failed")
        );

        let shared = second_screen_selected();
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        assert_eq!(next_step(&shared, start), Step::Switch);
        start_proving(&shared, 7, start);
        let mut seen_image = false;
        assert_eq!(
            read_back_image(&shared, 7, &mut seen_image, || Ok::<_, ()>(Some(1u8))),
            Ok(Some(1))
        );
        assert!(!proving(&shared) && seen_image);
    }

    /// A driver for a worker thread. Prepare or Enable can be held until
    /// the test lets it go.
    struct Gated {
        hold_prepare: bool,
        hold_enable: bool,
        entered: std::sync::mpsc::SyncSender<&'static str>,
        go: std::sync::mpsc::Receiver<()>,
        toggles: std::sync::Arc<Mutex<Vec<bool>>>,
        start: Instant,
        elapsed: Cell<Duration>,
    }

    impl Driver for Gated {
        fn outputs(&self) -> Vec<OutputInfo> {
            vec![output("primary", true)]
        }
        fn prepare(&self, _: &[OutputInfo]) {
            if self.hold_prepare {
                let _ = self.entered.send("prepare");
                let _ = self.go.recv();
            }
        }
        fn set_enabled(&self, enabled: bool) -> bool {
            if enabled && self.hold_enable {
                let _ = self.entered.send("enable");
                let _ = self.go.recv();
            }
            self.toggles.lock().push(enabled);
            true
        }
        fn now(&self) -> Instant {
            self.start + self.elapsed.get()
        }
        fn sleep(&self, duration: Duration) {
            self.elapsed.set(self.elapsed.get() + duration);
        }
    }

    type GatedWorker = (
        std::sync::mpsc::Receiver<&'static str>,
        std::sync::mpsc::Sender<()>,
        std::sync::Arc<Mutex<Vec<bool>>>,
    );

    /// The worker thread as the app runs it, with a [`Gated`] driver.
    fn spawn_gated_worker(
        shared: &SharedControl,
        hold_prepare: bool,
        hold_enable: bool,
    ) -> GatedWorker {
        let (entered_tx, entered) = std::sync::mpsc::sync_channel(4);
        let (go, go_rx) = std::sync::mpsc::channel();
        let toggles = std::sync::Arc::new(Mutex::new(Vec::new()));
        let (worker, record) = (shared.clone(), toggles.clone());
        let handle = std::thread::spawn(move || {
            let driver = Gated {
                hold_prepare,
                hold_enable,
                entered: entered_tx,
                go: go_rx,
                toggles: record,
                start: Instant::now(),
                elapsed: Cell::new(Duration::ZERO),
            };
            run(&worker, &driver, ATTACH_TIMEOUT, true);
        });
        *shared.vdd_worker.thread.lock() = Some(handle);
        (entered, go, toggles)
    }

    #[test]
    fn stopping_while_the_driver_prepares_never_enables_the_display() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let (entered, go, toggles) = spawn_gated_worker(&shared, true, false);
        send(&shared, Command::Attach);
        assert_eq!(entered.recv_timeout(Duration::from_secs(5)), Ok("prepare"));
        shared.stop();
        stream_stopped(&shared);
        go.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while shared.second_screen.lock().attaching && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!shared.second_screen.lock().attaching);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
        assert!(toggles.lock().is_empty());
        shut_down(&shared);
    }

    /// Graphics tablet keeps the streaming choice for later, and still ends
    /// the second screen as choosing Mirror does.
    #[test]
    fn choosing_the_tablet_ends_the_second_screen() {
        use std::sync::atomic::Ordering::SeqCst;
        // During a start: the display is never turned on for the tablet.
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let (entered, go, toggles) = spawn_gated_worker(&shared, true, false);
        send(&shared, Command::Attach);
        assert_eq!(entered.recv_timeout(Duration::from_secs(5)), Ok("prepare"));
        shared.tablet_requested.store(true, SeqCst);
        go.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while shared.second_screen.lock().attaching && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!shared.second_screen.lock().attaching);
        assert!(toggles.lock().is_empty());
        assert!(!note_attached_if_selected(&shared, "virtual".into()));
        shut_down(&shared);

        // During its first-picture check: the check doesn't wait, expired,
        // for the next second screen.
        let mut shared = second_screen_selected();
        connect_viewer(&shared);
        let start = Instant::now();
        *shared.vdd_status.lock() = VddStatus::Active;
        start_proving(&shared, 1, start);
        assert!(proving(&shared));
        shared.tablet_requested.store(true, SeqCst);
        assert_eq!(next_step(&shared, start), Step::Nothing);
        assert!(!proving(&shared));

        // Second screen again: its own generation starts it, not the
        // tablet's last ticks.
        *shared.vdd_status.lock() = VddStatus::WaitingForClient;
        shared.tablet_mode = true;
        shared.tablet_requested.store(false, SeqCst);
        let later = start + PROVE_TIMEOUT * 2;
        assert_eq!(next_step(&shared, later), Step::Nothing);
        shared.tablet_mode = false;
        assert_eq!(take_unproven(&shared, later), None);
        assert_eq!(next_step(&shared, later), Step::Attach);
    }

    /// Review round 2, defect 3: quitting turned the display off while the
    /// start prepared the driver's settings, and its Enable came after: a
    /// phantom monitor outlived the app.
    #[test]
    fn quitting_while_a_start_prepares_never_enables() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let (entered, go, toggles) = spawn_gated_worker(&shared, true, false);
        send(&shared, Command::Attach);
        assert_eq!(entered.recv_timeout(Duration::from_secs(5)), Ok("prepare"));
        let quitter = shared.clone();
        let quit = std::thread::spawn(move || shut_down(&quitter));
        while !quitting(&shared) {
            std::thread::sleep(Duration::from_millis(1));
        }
        go.send(()).unwrap();
        quit.join().unwrap();
        assert!(shared.vdd_worker.thread.lock().is_none(), "joined");
        assert!(toggles.lock().is_empty(), "{:?}", toggles.lock());
        // Nothing asked for after the quit reaches the driver.
        send(&shared, Command::Attach);
        assert!(shared.vdd_worker.queue.lock().commands.is_empty());
    }

    #[test]
    fn a_stop_or_mode_change_during_the_last_desktop_read_prevents_enable() {
        for stop in [true, false] {
            let shared = second_screen_selected();
            connect_viewer(&shared);
            let cancel = || {
                if stop {
                    stream_stopped(&shared);
                } else {
                    *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
                }
            };
            let driver = FakeDriver {
                on_arrangement: Some(&cancel),
                ..FakeDriver::new(secs(1.), None, &|_| {})
            };
            assert_eq!(next_step(&shared, driver.now()), Step::Attach);
            attach(&shared, &driver, ATTACH_TIMEOUT);
            assert_eq!(driver.calls(), [Call::Prepare]);
            assert!(driver.toggles.borrow().is_empty());
            assert!(shared.vdd_worker.queue.lock().started_session.is_none());
        }
    }

    /// The other half of defect 3: an Enable already running when the app
    /// quits finishes before quitting goes on to its Disable.
    #[test]
    fn quitting_waits_for_an_enable_in_flight() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let (entered, go, toggles) = spawn_gated_worker(&shared, false, true);
        send(&shared, Command::Attach);
        assert_eq!(entered.recv_timeout(Duration::from_secs(5)), Ok("enable"));
        // Without joining it: an Enable can outlast the join's bound.
        let worker = shared.vdd_worker.thread.lock().take().unwrap();
        let (done_tx, done) = std::sync::mpsc::channel();
        let quitter = shared.clone();
        let quit = std::thread::spawn(move || {
            shut_down(&quitter);
            let _ = done_tx.send(());
        });
        assert!(
            done.recv_timeout(Duration::from_millis(300)).is_err(),
            "quitting went on while an Enable ran"
        );
        go.send(()).unwrap();
        done.recv_timeout(Duration::from_secs(5)).unwrap();
        quit.join().unwrap();
        worker.join().unwrap();
        // The worker leaves the Disable to the quit, which runs it next.
        assert_eq!(*toggles.lock(), vec![true]);
    }

    /// Never attaches, and its clock stops 20 s into the wait, so the
    /// worker polls until it is told to quit.
    struct StuckWaiting {
        toggles: std::sync::Arc<Mutex<Vec<bool>>>,
        waiting: std::sync::mpsc::SyncSender<()>,
        start: Instant,
        elapsed: Cell<Duration>,
    }

    impl Driver for StuckWaiting {
        fn outputs(&self) -> Vec<OutputInfo> {
            vec![output("primary", true)]
        }
        fn prepare(&self, _: &[OutputInfo]) {}
        fn set_enabled(&self, enabled: bool) -> bool {
            self.toggles.lock().push(enabled);
            true
        }
        fn now(&self) -> Instant {
            self.start + self.elapsed.get()
        }
        fn sleep(&self, duration: Duration) {
            if self.elapsed.get() < secs(20.0) {
                self.elapsed.set(self.elapsed.get() + duration);
            } else {
                let _ = self.waiting.try_send(());
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Quitting 20 s into the 30 s wait, with the worker thread as the app
    /// runs it: the worker stops within the quit's join bound and leaves the
    /// Disable to the quit, and nothing is recorded as failed.
    #[test]
    fn quitting_during_a_long_wait_stops_the_worker_in_time() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let (waiting_tx, waiting) = std::sync::mpsc::sync_channel(1);
        let toggles = std::sync::Arc::new(Mutex::new(Vec::new()));
        let exited = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (worker, record, done) = (shared.clone(), toggles.clone(), exited.clone());
        let handle = std::thread::spawn(move || {
            let driver = StuckWaiting {
                toggles: record,
                waiting: waiting_tx,
                start: Instant::now(),
                elapsed: Cell::new(Duration::ZERO),
            };
            run(&worker, &driver, ATTACH_TIMEOUT, true);
            done.store(true, Ordering::SeqCst);
        });
        *shared.vdd_worker.thread.lock() = Some(handle);
        send(&shared, Command::Attach);
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        let quit_at = Instant::now();
        shut_down(&shared);
        assert!(quit_at.elapsed() < QUIT_JOIN, "{:?}", quit_at.elapsed());
        assert!(exited.load(Ordering::SeqCst), "the worker stopped");
        assert_eq!(*toggles.lock(), vec![true]);
        assert_eq!(remembered_failure(&shared), None);
    }

    /// Review round 2, defect 4: the grace period ended and a capture
    /// generation asked for the display to be turned off, but the worker
    /// acted before the generation published the status. It read `Active`,
    /// took the display as wanted, and nothing asked again. Only a start
    /// claimed since keeps it now.
    #[test]
    fn a_release_turns_the_display_off_whatever_status_it_reads() {
        let shared = second_screen_selected();
        note_attached(&shared, "virtual".into());
        shared.second_screen.lock().release_requested = true;
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
        release(&shared, &driver);
        assert_eq!(*driver.toggles.borrow(), vec![(Duration::ZERO, false)]);
        assert_eq!(*shared.vdd_output.lock(), None);
    }

    #[test]
    fn only_stops_that_need_a_manual_start_release_the_display() {
        use crate::supervisor::{finish_pipeline_effect, Effect, Stage, SupervisorState};
        let now = Instant::now();
        for (effect, state, release) in [
            (Effect::StopPipeline, SupervisorState::Stopped, true),
            (
                Effect::StopPipeline,
                SupervisorState::Failed {
                    reason: "repeated failure".into(),
                    stage: Stage::Encoder,
                },
                true,
            ),
            (
                Effect::StopPipeline,
                SupervisorState::BackingOff {
                    until: now,
                    attempt: 1,
                },
                false,
            ),
            (
                Effect::StopPipeline,
                SupervisorState::WaitingForPort { next_check: now },
                false,
            ),
            (
                Effect::Restart,
                SupervisorState::Running { generation: 1 },
                false,
            ),
        ] {
            let shared = second_screen_selected();
            connect_viewer(&shared);
            note_attached(&shared, "virtual".into());
            start_proving(&shared, 1, now);
            finish_pipeline_effect(&effect, &state, &shared, &Mutex::default(), &mut None, 1);
            let driver = FakeDriver::new(Duration::ZERO, None, &|_| {});
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            assert_eq!(shared.vdd_output.lock().is_none(), release, "{state:?}");
            assert_eq!(proving(&shared), !release, "{state:?}");
            if release {
                assert_eq!(*driver.toggles.borrow(), [(Duration::ZERO, false)]);
                assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
            } else {
                assert!(driver.toggles.borrow().is_empty(), "{state:?}");
            }
        }
    }

    #[test]
    fn stop_while_attaching_or_setting_the_mode_turns_off_the_display_once() {
        for delay in [Duration::ZERO, secs(25.0)] {
            let shared = second_screen_selected();
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
            send(&shared, Command::Attach);
            let stop = Once::at(secs(3.0));
            let on_sleep = |elapsed| {
                stop.run(elapsed, || {
                    disconnect(&shared);
                    shared.stop();
                    stream_stopped(&shared);
                })
            };
            let mut driver = FakeDriver::new(secs(2.0), Some(delay), &on_sleep);
            driver.settle_takes = secs(3.0);
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            assert!(stop.done.get());
            assert_eq!(
                *driver.toggles.borrow(),
                [(secs(2.0), true), (secs(2.0) + MIN_TOGGLE_GAP, false),]
            );
            assert!(shared.vdd_output.lock().is_none());
            assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
            assert_eq!(remembered_failure(&shared), None);
        }
    }

    #[test]
    fn stop_cleans_up_an_enable_that_can_finish_after_its_timeout() {
        for (report, late) in [
            (Err("display task timed out"), true),
            (Err("display task queued"), true),
            (Err("display tasks missing"), false),
            (Err("display task not responding"), false),
            (Ok(DeviceState::Missing), false),
        ] {
            let shared = second_screen_selected();
            let driver = FakeDriver {
                enable_fails: Some(report),
                ..FakeDriver::new(secs(1.0), None, &|_| {})
            };
            connect_and_attach(&shared, &driver);
            assert!(shared.vdd_output.lock().is_none());
            assert!(!shared.second_screen.lock().attaching);
            if late {
                driver.on_since.set(Some(driver.elapsed.get()));
            }
            for _ in 0..2 {
                stream_stopped(&shared);
                run(&shared, &driver, ATTACH_TIMEOUT, false);
            }
            assert!(driver.on_since.get().is_none(), "{report:?}");
            assert_eq!(driver.toggles.borrow().len(), usize::from(late));
            assert_eq!(*shared.vdd_status.lock(), VddStatus::TaskFailed);
        }
    }

    #[test]
    fn mirror_releases_a_late_enable_even_when_the_mode_changed_during_the_task() {
        for during in [false, true] {
            let shared = second_screen_selected();
            let mirror = || {
                *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
                let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
                assert_eq!(
                    reconcile_virtual_display(&CaptureTarget::PrimaryAuto, &shared, generation),
                    Some(CaptureTarget::PrimaryAuto)
                );
            };
            let change = Once::at(secs(0.5));
            let on_sleep = |elapsed| {
                if during {
                    change.run(elapsed, mirror);
                }
            };
            let driver = FakeDriver {
                enable_fails: Some(Err("display task timed out")),
                ..FakeDriver::new(secs(1.0), None, &on_sleep)
            };
            connect_and_attach(&shared, &driver);
            if !during {
                mirror();
            }
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            assert_eq!(
                *driver.toggles.borrow(),
                [(secs(1.0) + MIN_TOGGLE_GAP, false)]
            );
            assert!(!needs_release(&shared));
        }
    }

    #[test]
    fn a_failed_disable_gets_one_retry_and_keeps_ownership_until_success() {
        let shared = second_screen_selected();
        note_attached(&shared, "virtual".into());
        let driver = FakeDriver::new(Duration::ZERO, None, &|_| {});
        driver.disable_failures.set(2);
        stream_stopped(&shared);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(shared.vdd_output.lock().as_deref(), Some("virtual"));
        assert_eq!(
            *driver.toggles.borrow(),
            [(Duration::ZERO, false), (MIN_TOGGLE_GAP, false)]
        );
        // A second Stop in the stopped state is a no-op. The next Start,
        // with no viewer yet, must still clean up the old display.
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::PrimaryAuto)
        );
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.toggles.borrow().len(), 3);
        assert!(shared.vdd_output.lock().is_none());
    }

    #[test]
    fn stop_retries_an_unconfirmed_disable_without_an_output_after_the_cooldown() {
        let shared = second_screen_selected();
        let driver = FakeDriver::new(Duration::ZERO, None, &|_| {});
        driver.disable_failures.set(2);
        // An attach cancelled before it could publish the output.
        disable(&shared, &driver);
        assert!(shared.vdd_output.lock().is_none());
        shared.second_screen.lock().task_health = Some(crate::vdd::VddTaskHealth::NotResponding);
        stream_stopped(&shared);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(
            *driver.toggles.borrow(),
            [
                (Duration::ZERO, false),
                (MIN_TOGGLE_GAP, false),
                (MIN_TOGGLE_GAP + crate::vdd::STUCK_COOLDOWN, false),
            ]
        );
        assert!(!needs_release(&shared));
    }

    #[test]
    fn a_confirmed_disable_failure_can_keep_the_same_extended_display() {
        let shared = second_screen_selected();
        note_attached(&shared, "virtual".into());
        let driver = FakeDriver {
            screens: Some(&extended),
            paths: Some(&|elapsed| Some(paths(&extended(elapsed)))),
            enable_fails: Some(Err("display tasks missing")),
            ..FakeDriver::new(Duration::ZERO, None, &|_| {})
        };
        driver.disable_rejected.set(true);
        driver.disable_failures.set(2);
        stream_stopped(&shared);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert!(needs_release(&shared));
        connect_and_attach(&shared, &driver);
        assert_streams(&shared, &driver, "virtual");
        assert_eq!(driver.calls(), [Call::Disable, Call::Disable]);
        assert!(
            driver.monitors_read.borrow().is_empty(),
            "it never went off"
        );
    }

    #[test]
    fn a_refused_retry_does_not_clear_an_unknown_disable_or_trust_a_reused_name() {
        for unknown_first in [true, false] {
            let shared = second_screen_selected();
            note_attached(&shared, "virtual".into());
            let real_screen = Cell::new(false);
            let read_paths = |elapsed| {
                let mut active = paths(&extended(elapsed));
                if real_screen.get() {
                    active[1].virtual_display = false;
                }
                Some(active)
            };
            let driver = FakeDriver {
                screens: Some(&extended),
                paths: Some(&read_paths),
                enable_fails: Some(Err("display tasks missing")),
                ..FakeDriver::new(Duration::ZERO, None, &|_| {})
            };
            driver.disable_failures.set(3);
            if unknown_first {
                assert!(!try_disable(&shared, &driver));
            }
            driver.disable_rejected.set(true);
            stream_stopped(&shared);
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            assert!(needs_release(&shared));
            // A real monitor took this name between Stop and the new Start.
            real_screen.set(!unknown_first);
            connect_and_attach(&shared, &driver);
            assert!(driver.calls().contains(&Call::Enable));
            assert_eq!(*shared.vdd_status.lock(), VddStatus::TaskFailed);
            assert_eq!(reusable_output(&shared), None);
        }
    }

    #[test]
    fn a_reconnect_that_leaves_during_the_gap_resumes_the_interrupted_release() {
        let shared = second_screen_selected();
        note_attached(&shared, "virtual".into());
        let reconnect = Once::at(secs(1.0));
        let goodbye = Once::at(secs(2.0));
        let on_sleep = |elapsed| {
            reconnect.run(elapsed, || {
                connect_viewer(&shared);
                assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
                send(&shared, Command::Attach);
            });
            goodbye.run(elapsed, || disconnect(&shared));
        };
        let driver = FakeDriver::new(Duration::ZERO, Some(Duration::ZERO), &on_sleep);
        driver.on_since.set(Some(Duration::ZERO));
        driver.disable_failures.set(1);
        stream_stopped(&shared);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert!(reconnect.done.get() && goodbye.done.get());
        assert_eq!(
            *driver.toggles.borrow(),
            [(Duration::ZERO, false), (MIN_TOGGLE_GAP, false)]
        );
        assert!(driver.on_since.get().is_none());
        assert!(!needs_release(&shared));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
    }

    #[test]
    fn a_new_start_cancels_the_retry_but_waits_out_the_old_disable_before_reuse() {
        let shared = second_screen_selected();
        note_attached(&shared, "virtual".into());
        let start = Once::at(secs(1.0));
        let on_sleep = |elapsed| {
            start.run(elapsed, || {
                connect_viewer(&shared);
                assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
            })
        };
        let driver = FakeDriver {
            screens: Some(&extended),
            paths: Some(&|elapsed| Some(paths(&extended(elapsed)))),
            ..FakeDriver::new(Duration::ZERO, None, &on_sleep)
        };
        shared.second_screen.lock().task_health = Some(crate::vdd::VddTaskHealth::NotResponding);
        driver.disable_failures.set(1);
        stream_stopped(&shared);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert!(start.done.get());
        assert_eq!(driver.toggles.borrow().len(), 1);
        assert_eq!(shared.vdd_output.lock().as_deref(), Some("virtual"));
        // The monitor is still listed. A fresh Enable waits for the old
        // Disable in Task Scheduler. Reuse would bypass that wait.
        send(&shared, Command::Attach);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(
            *driver.toggles.borrow(),
            [(Duration::ZERO, false), (crate::vdd::STUCK_COOLDOWN, true)]
        );
        assert_streams(&shared, &driver, "virtual");
    }

    /// The grace period's end, through a capture generation and the worker:
    /// one Disable.
    #[test]
    fn the_grace_period_ends_with_one_disable() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        note_attached(&shared, "virtual".into());
        let start = Instant::now();
        assert_eq!(next_step(&shared, start), Step::Switch);
        disconnect(&shared);
        assert_eq!(next_step(&shared, start), Step::Nothing);
        assert_eq!(next_step(&shared, start + RELEASE_GRACE), Step::Release);
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::PrimaryAuto)
        );
        assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(*driver.toggles.borrow(), vec![(Duration::ZERO, false)]);
        assert_eq!(*shared.vdd_output.lock(), None);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.toggles.borrow().len(), 1);
    }

    /// The iPad came back after the release was asked for, before the
    /// worker ran it: no change, and the start reuses the display.
    #[test]
    fn a_viewer_back_before_the_release_runs_keeps_the_display() {
        let shared = second_screen_selected();
        note_attached(&shared, "virtual".into());
        shared.second_screen.lock().release_requested = true;
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::PrimaryAuto)
        );
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        send(&shared, Command::Attach);
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
        driver.on_since.set(Some(Duration::ZERO));
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert!(driver.toggles.borrow().is_empty());
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert_eq!(next_step(&shared, driver.now()), Step::Switch);
    }

    fn mode(width: u32, height: u32) -> VddMode {
        VddMode {
            width,
            height,
            refresh_hz: 60,
        }
    }

    /// Review r1: a second screen still on when an iPad connects has the
    /// modes written for the iPad it was turned on for. The same iPad
    /// takes it as it is; another with the same panel gets its own mode set
    /// on it; one with another panel gets the driver turned off and on, so
    /// it reads that iPad's modes.
    #[test]
    fn another_ipad_back_within_the_release_grace_gets_its_own_modes() {
        let on_sleep = |_| {};
        // The display was turned on for iPad 1, and is still on.
        let left_on = |next: Option<(u64, (u16, u16))>| {
            let shared = second_screen_selected();
            connect_ipad(&shared, 1, (1488, 2266));
            prepare_for_connected(&shared);
            note_attached(&shared, "virtual".into());
            shared.second_screen.lock().attaching = false;
            disconnect(&shared);
            if let Some((device, panel)) = next {
                connect_ipad(&shared, device, panel);
            }
            let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
            driver.on_since.set(Some(Duration::ZERO));
            (shared, driver)
        };

        let (shared, driver) = left_on(Some((1, (1488, 2266))));
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(driver.calls(), [], "the same iPad");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);

        // Another iPad with the same panel, and its own choice.
        let (shared, driver) = left_on(None);
        let modes = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        assert!(shared.vdd_resolutions.lock().choose(2, &modes, (1132, 744)));
        connect_ipad(&shared, 2, (1488, 2266));
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(driver.calls(), [Call::Settle]);
        assert_eq!(*driver.wanted.borrow(), [Some(mode(1132, 744))]);
        assert!(driver.toggles.borrow().is_empty());
        assert_eq!(*shared.vdd_output.lock(), Some("virtual".into()));

        // Another panel: off, then on with that iPad's modes.
        let (shared, driver) = left_on(Some((2, (1668, 2388))));
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(
            driver.calls(),
            [Call::Disable, Call::Prepare, Call::Enable, Call::Settle]
        );
        let toggles = driver.toggles.borrow().clone();
        assert!(toggles[1].0 - toggles[0].0 >= MIN_TOGGLE_GAP, "{toggles:?}");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert_eq!(*shared.vdd_output.lock(), Some("virtual".into()));

        // The driver's own modes (Match the iPad's resolution off): kept.
        let (shared, driver) = left_on(Some((2, (1668, 2388))));
        *shared.vdd_prepared.lock() = None;
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(driver.calls(), []);

        // Mirror chosen while the other iPad's mode was set: turned off.
        let shared = second_screen_selected();
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        note_attached(&shared, "virtual".into());
        disconnect(&shared);
        connect_ipad(&shared, 2, (1488, 2266));
        let mirror = Once::at(secs(0.5));
        let on_sleep = |elapsed| {
            mirror.run(elapsed, || {
                *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
            })
        };
        let mut driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
        driver.on_since.set(Some(Duration::ZERO));
        driver.settle_takes = secs(2.0);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(driver.calls(), [Call::Settle, Call::Disable]);
        assert_eq!(*shared.vdd_output.lock(), None);
    }

    /// Review r6: a reused display is kept only for the iPad it was last
    /// settled for, with the same modes and refresh rate. After iPad 1 then
    /// iPad 2 (same panel), iPad 1 back gets its own size, not iPad 2's; the
    /// same iPad with another refresh rate or panel gets the driver restarted.
    #[test]
    fn a_reused_display_is_kept_only_for_the_ipad_and_modes_it_was_settled_for() {
        let on_sleep = |_| {};
        let modes = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        let shared = second_screen_selected();
        for (device, size) in [(1, (1510, 992)), (2, (1132, 744))] {
            assert!(shared.vdd_resolutions.lock().choose(device, &modes, size));
        }
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        note_attached(&shared, "virtual".into());
        shared.second_screen.lock().attaching = false;
        let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
        driver.on_since.set(Some(Duration::ZERO));
        for device in [2, 1] {
            disconnect(&shared);
            connect_ipad(&shared, device, (1488, 2266));
            attach(&shared, &driver, ATTACH_TIMEOUT);
            shared.second_screen.lock().attaching = false;
        }
        assert_eq!(driver.calls(), [Call::Settle, Call::Settle]);
        assert_eq!(
            *driver.wanted.borrow(),
            [Some(mode(1132, 744)), Some(mode(1510, 992))],
            "iPad 1 back gets its own size"
        );
        assert!(driver.toggles.borrow().is_empty());

        // Review r10: the same iPad with another refresh rate (Low Power
        // Mode), with no saved choice or with one: kept, as 0.3.4 keeps it,
        // since the loaded modes have its sizes. Another panel: restarted.
        let modes = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        for (before, after, saved, restarts) in [
            (120, 60, None, false),
            (60, 120, None, false),
            (120, 60, Some((1510, 992)), false),
            (60, 120, Some((1510, 992)), false),
        ] {
            let shared = second_screen_selected();
            if let Some(saved) = saved {
                assert!(shared.vdd_resolutions.lock().choose(1, &modes, saved));
            }
            connect_ipad_at(&shared, 1, (1488, 2266), before);
            prepare_for_connected(&shared);
            note_attached(&shared, "virtual".into());
            shared.second_screen.lock().attaching = false;
            disconnect(&shared);
            connect_ipad_at(&shared, 1, (1488, 2266), after);
            let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
            driver.on_since.set(Some(Duration::ZERO));
            attach(&shared, &driver, ATTACH_TIMEOUT);
            assert_eq!(driver.calls(), [], "{before} to {after} Hz, {saved:?}");
            assert!(!restarts);
        }
        let shared = second_screen_selected();
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        note_attached(&shared, "virtual".into());
        shared.second_screen.lock().attaching = false;
        disconnect(&shared);
        connect_ipad(&shared, 1, (1668, 2388));
        let driver = FakeDriver::new(secs(3.0), Some(Duration::ZERO), &on_sleep);
        driver.on_since.set(Some(Duration::ZERO));
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(
            driver.calls(),
            [Call::Disable, Call::Prepare, Call::Enable, Call::Settle],
            "another panel"
        );
    }

    /// iPad 1 (2266x1488) streams on the second screen at its own size.
    fn streaming_for_ipad_1<'a>(on_sleep: &'a dyn Fn(Duration)) -> (SharedControl, FakeDriver<'a>) {
        let shared = second_screen_selected();
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        shared.second_screen.lock().attaching = false;
        assert_eq!(shared.vdd_live.lock().size, Some((2266, 1488)));
        assert_eq!(driver.calls(), [Call::Prepare, Call::Enable, Call::Settle]);
        assert!(!settle_queued(&shared));
        (shared, driver)
    }

    const OWN: (u32, u32) = (2266, 1488);

    /// iPad 1 (2266x1488) at Normal text on a new install, on a PC that can
    /// scale the display. Windows had it at 125 %.
    fn sharp_for_ipad_1<'a>(on_sleep: &'a dyn Fn(Duration)) -> (SharedControl, FakeDriver<'a>) {
        let shared = second_screen_selected();
        crate::sharp_text::turn_on(&shared);
        shared.vdd_resolutions.lock().normal_text = true;
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), on_sleep);
        driver.step.set(1);
        (shared, driver)
    }

    fn start(shared: &SharedControl, driver: &FakeDriver) {
        attach(shared, driver, ATTACH_TIMEOUT);
        shared.second_screen.lock().attaching = false;
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
    }

    /// The worker looks at the display again a second later.
    fn look(shared: &SharedControl, driver: &FakeDriver) {
        driver.sleep(scale::LOOK_EVERY);
        scale::watch(shared, driver);
        run(shared, driver, ATTACH_TIMEOUT, false);
    }

    fn pick(shared: &SharedControl, driver: &FakeDriver, text: TextSize) {
        crate::capture::pick_text_size(shared, text);
        run(shared, driver, ATTACH_TIMEOUT, false);
    }

    /// The size the app shows, the text size it looks like and the one saved.
    fn shown(shared: &SharedControl) -> ((u32, u32), Option<TextSize>, Option<TextSize>) {
        let menu = crate::capture::vdd_resolution_menu(shared).unwrap();
        (menu.current, menu.text, menu.saved_text)
    }

    #[test]
    fn a_text_size_is_a_scale_at_the_ipad_s_own_pixels() {
        use TextSize::*;
        let on_sleep = |_| {};
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        start(&shared, &driver);
        assert_eq!(*driver.scaled.borrow(), [2], "150 %");
        assert_eq!(shown(&shared), (OWN, Some(Normal), Some(Normal)));
        for (text, step) in [(Bigger, 4), (MoreRoom, 0), (Normal, 2)] {
            pick(&shared, &driver, text);
            assert_eq!(driver.step.get(), step);
            assert_eq!(shown(&shared), (OWN, Some(text), Some(text)));
            look(&shared, &driver);
        }
        assert_eq!(*driver.sets.borrow(), [OWN], "one mode for all of them");
        assert_eq!(driver.scaled.borrow().len(), 4);

        // Turned, the scale stays.
        turn(&shared, &driver, Orientation::Portrait);
        assert_eq!(shown(&shared), ((1488, 2266), Some(Normal), Some(Normal)));
        assert_eq!(driver.step.get(), 2);
    }

    #[test]
    fn windows_has_its_own_scale_back_when_the_app_is_done_with_the_display() {
        let on_sleep = |_| {};
        // Turned off, and quit with it on.
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        start(&shared, &driver);
        disable(&shared, &driver);
        assert_eq!(*driver.scaled.borrow(), [2, 1]);

        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        start(&shared, &driver);
        shared.vdd_worker.queue.lock().quitting = true;
        run(&shared, &driver, ATTACH_TIMEOUT, true);
        assert_eq!(*driver.scaled.borrow(), [2, 1]);

        // Pixels chosen in the list, not a text size.
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        start(&shared, &driver);
        for size in [(1920, 1080), OWN] {
            crate::capture::click_vdd_resolution(&shared, size);
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            assert_eq!(driver.size.get(), Some(size));
            assert_eq!(*driver.scaled.borrow(), [2, 1], "left alone");
        }
        // As an iPad from before the update.
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        shared.vdd_resolutions.lock().normal_text = false;
        start(&shared, &driver);
        look(&shared, &driver);
        assert_eq!(*driver.scaled.borrow(), [] as [i32; 0]);
        // 125 % has the most room of the three, and 100 % can be picked.
        let more_room = Some(TextSize::MoreRoom);
        assert_eq!(shown(&shared), (OWN, more_room, more_room));
    }

    #[test]
    fn where_windows_takes_no_scale_the_ipad_enlarges_a_smaller_size() {
        let on_sleep = |_| {};
        let normal = (1700, 1116);
        let bigger = (1132, 744);
        for (steps, keeps, tried_again) in [
            (None, false, true),
            // Its clear answer: too few.
            (Some(1), false, false),
            (Some(4), true, true),
        ] {
            let (shared, driver) = sharp_for_ipad_1(&on_sleep);
            driver.steps.set(steps);
            driver.keeps_scale.set(keeps);
            start(&shared, &driver);
            let text = Some(TextSize::Normal);
            assert_eq!(shown(&shared), (normal, text, text), "{steps:?}");
            assert_eq!(*driver.sets.borrow(), [OWN, normal]);
            for _ in 0..3 {
                look(&shared, &driver);
            }
            assert_eq!(driver.sets.borrow().len(), 2, "not by itself");
            pick(&shared, &driver, TextSize::Bigger);
            assert_eq!(shown(&shared).0, bigger);
            let sets: &[_] = if tried_again {
                &[OWN, normal, OWN, bigger]
            } else {
                &[OWN, normal, bigger]
            };
            assert_eq!(*driver.sets.borrow(), sets, "{steps:?}");
            let asked = if keeps { vec![2, 1, 4, 1] } else { Vec::new() };
            assert_eq!(*driver.scaled.borrow(), asked);
        }
    }

    #[test]
    fn one_question_without_an_answer_takes_nothing_from_the_ipad() {
        let on_sleep = |_| {};
        let text = Some(TextSize::Normal);
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        driver.blind_reads.set(1);
        start(&shared, &driver);
        assert_eq!(shown(&shared), (OWN, text, text));
        assert_eq!(*driver.sets.borrow(), [OWN]);

        // None for longer: until the next connection.
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        driver.blind_reads.set(20);
        start(&shared, &driver);
        assert_eq!(shown(&shared), ((1700, 1116), text, text));
        driver.blind_reads.set(0);
        disconnect(&shared);
        release(&shared, &driver);
        connect_ipad(&shared, 1, (1488, 2266));
        shared.sharp_text.connected();
        start(&shared, &driver);
        assert_eq!(shown(&shared), (OWN, text, text));
    }

    /// Windows takes no scale while the PC is locked. Once it is unlocked the
    /// iPad has the one for its text size.
    #[test]
    fn a_pc_that_was_locked_gives_the_scale_once_it_is_unlocked() {
        use std::sync::{atomic::AtomicBool, Arc};
        let on_sleep = |_| {};
        let text = Some(TextSize::Normal);
        for blind in [0, u32::MAX] {
            let (shared, driver) = sharp_for_ipad_1(&on_sleep);
            let away = Arc::new(AtomicBool::new(true));
            shared.second_screen.lock().fake_desktop_away = Some(away.clone());
            driver.takes_no_scale.set(true);
            driver.blind_reads.set(blind);
            start(&shared, &driver);
            look(&shared, &driver);
            assert_eq!(shown(&shared), ((1700, 1116), text, text));

            driver.takes_no_scale.set(false);
            driver.blind_reads.set(0);
            away.store(false, Ordering::Relaxed);
            look(&shared, &driver);
            assert_eq!(shown(&shared), (OWN, text, text));
            assert_eq!(*driver.scaled.borrow(), [2]);
            look(&shared, &driver);
            assert_eq!(driver.sets.borrow().len(), 3, "once");
        }

        // The same for a scale of its own.
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        start(&shared, &driver);
        driver.step.set(3);
        look(&shared, &driver);
        look(&shared, &driver);
        disable(&shared, &driver);
        driver.step.set(1);
        let away = Arc::new(AtomicBool::new(true));
        shared.second_screen.lock().fake_desktop_away = Some(away.clone());
        driver.takes_no_scale.set(true);
        start(&shared, &driver);
        assert_eq!(driver.step.get(), 1);
        driver.takes_no_scale.set(false);
        away.store(false, Ordering::Relaxed);
        look(&shared, &driver);
        assert_eq!((driver.size.get(), driver.step.get()), (Some(OWN), 3));
    }

    /// Before the first picture the encoder is known by name only.
    #[test]
    fn a_pc_with_only_its_processor_starts_at_the_smaller_size() {
        let on_sleep = |_| {};
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        shared.sharp_text.encoder_chosen("libx264");
        start(&shared, &driver);
        shared
            .sharp_text
            .encoder_opened("libx264", 60, false, driver.now());
        look(&shared, &driver);
        assert_eq!(*driver.sets.borrow(), [(1700, 1116)], "no change to see");
    }

    /// Someone who chose Bigger text for the Duo's outer screen in an earlier
    /// version had twice its own pixels.
    #[test]
    fn bigger_text_on_the_duo_s_outer_screen_stays_as_large_as_it_was() {
        const OUTER: (u32, u32) = (2034, 1398);
        let on_sleep = |_| {};
        // What Windows offers, what it was, and what a new pick gives.
        for (steps, before, picked) in [(4, 4, 2), (3, 3, 2), (2, 2, 2)] {
            let shared = second_screen_selected();
            crate::sharp_text::turn_on(&shared);
            connect_ipad(&shared, 1, (1398, 2034));
            let modes = crate::vdd_settings::modes_for_client(1398, 2034, 60);
            let sizes = crate::vdd_settings::sizes(&modes);
            let [_, _, small] = crate::vdd_settings::text_sizes(&sizes).unwrap();
            assert!(shared.vdd_resolutions.lock().choose(1, &modes, small));
            prepare_for_connected(&shared);
            let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
            driver.steps.set(Some(steps));
            start(&shared, &driver);
            let bigger = Some(TextSize::Bigger);
            assert_eq!(shown(&shared), (OUTER, bigger, bigger));
            assert_eq!(driver.step.get(), before);
            pick(&shared, &driver, TextSize::Bigger);
            assert_eq!(driver.step.get(), before, "chosen already");
            pick(&shared, &driver, TextSize::Normal);
            assert_eq!(driver.step.get(), 1);
            pick(&shared, &driver, TextSize::Bigger);
            assert_eq!(driver.step.get(), picked);
        }
    }

    /// The iPad's connection breaks and is back. `off`: after so long that the
    /// display was turned off.
    fn comes_back(shared: &SharedControl, driver: &FakeDriver, ipad: u64, off: bool) {
        disconnect(shared);
        if off {
            release(shared, driver);
        }
        connect_ipad(shared, ipad, (1488, 2266));
        shared.sharp_text.connected();
        if off {
            start(shared, driver);
        } else {
            check_kept(shared, driver, ATTACH_TIMEOUT);
            run(shared, driver, ATTACH_TIMEOUT, false);
        }
    }

    fn away(shared: &SharedControl) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        let away = std::sync::Arc::<std::sync::atomic::AtomicBool>::default();
        shared.second_screen.lock().fake_desktop_away = Some(away.clone());
        away
    }

    #[test]
    fn what_windows_refuses_is_not_tried_for_ever() {
        let on_sleep = |_| {};
        let normal = (1700, 1116);
        for steps in [None, Some(4)] {
            let (shared, driver) = sharp_for_ipad_1(&on_sleep);
            driver.steps.set(steps);
            driver.keeps_scale.set(true);
            start(&shared, &driver);
            comes_back(&shared, &driver, 1, false);
            let twice = [OWN, normal, OWN, normal];
            assert_eq!(*driver.sets.borrow(), twice, "once more");
            for off in [false, true, false] {
                comes_back(&shared, &driver, 1, off);
                look(&shared, &driver);
            }
            assert_eq!(*driver.sets.borrow(), twice);
            // Someone picks a size, and now Windows takes it.
            driver.steps.set(Some(4));
            driver.keeps_scale.set(false);
            pick(&shared, &driver, TextSize::Normal);
            assert_eq!(shown(&shared).0, OWN);

            // The desktop is away whenever the display changes.
            let (shared, driver) = sharp_for_ipad_1(&on_sleep);
            let away = away(&shared);
            driver.steps.set(steps);
            driver.keeps_scale.set(true);
            away.store(true, Ordering::Relaxed);
            start(&shared, &driver);
            for _ in 0..60 {
                away.store(false, Ordering::Relaxed);
                driver.sleep(scale::LOOK_EVERY);
                scale::watch(&shared, &driver);
                away.store(true, Ordering::Relaxed);
                run(&shared, &driver, ATTACH_TIMEOUT, false);
            }
            assert_eq!(driver.sets.borrow().len(), 8, "{steps:?}");
        }
    }

    /// The PC is locked during a session, and Windows neither says nor takes
    /// a scale. Whatever happens then, it has its own back in the end.
    #[test]
    fn windows_has_its_own_scale_back_after_the_pc_was_locked() {
        let on_sleep = |_| {};
        for blind in [0, u32::MAX] {
            for what in 0..5 {
                let (shared, driver) = sharp_for_ipad_1(&on_sleep);
                let away = away(&shared);
                start(&shared, &driver);
                let locked = |locked| {
                    away.store(locked, Ordering::Relaxed);
                    driver.takes_no_scale.set(locked);
                    driver.blind_reads.set(if locked { blind } else { 0 });
                };
                locked(true);
                look(&shared, &driver);
                match what {
                    0 => pick(&shared, &driver, TextSize::Bigger),
                    1 => comes_back(&shared, &driver, 1, false),
                    2 => comes_back(&shared, &driver, 1, true),
                    3 => {
                        comes_back(&shared, &driver, 2, false);
                        pick(&shared, &driver, TextSize::Bigger);
                    }
                    _ => {
                        pick(&shared, &driver, TextSize::Bigger);
                        locked(false);
                        comes_back(&shared, &driver, 2, false);
                    }
                }
                locked(false);
                (0..5).for_each(|_| look(&shared, &driver));
                assert_eq!(shown(&shared).0, OWN, "{blind} {what}");
                disable(&shared, &driver);
                assert_eq!(driver.step.get(), 1, "{blind} {what}");
            }
        }
    }

    /// Windows sets the scale, but then neither says so nor takes the one from
    /// before. That one is there again at the latest after the next start.
    #[test]
    fn a_scale_that_windows_does_not_take_back_at_once_is_not_forgotten() {
        let on_sleep = |_| {};
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        driver.sticks.set(true);
        start(&shared, &driver);
        assert_eq!((driver.step.get(), shown(&shared).0), (2, (1700, 1116)));
        assert_eq!(*driver.scaled.borrow(), [2, 1]);
        driver.sticks.set(false);
        driver.blind_reads.set(0);
        disable(&shared, &driver);
        start(&shared, &driver);
        disable(&shared, &driver);
        assert_eq!(driver.step.get(), 1);
    }

    /// Smoother at 120 on a card that opens its encoder again for another
    /// rate.
    fn with_smoother(shared: &SharedControl) {
        shared.target_fps.store(120, Ordering::SeqCst);
        shared.client_preferred_fps.store(120, Ordering::SeqCst);
        let mut picture = shared.picture.lock();
        picture.choose(Some(crate::picture::Picture::Smoother));
        picture.stream_started(15_000_000);
        picture.screen_shows(120);
    }

    /// So many seconds of it, each with the pictures the screen shows and
    /// those the card manages at the smaller size and at the iPad's own. How
    /// many of the seconds have the iPad's own pixels, and how many rest at 60.
    fn seconds_of_smoother(
        shared: &SharedControl,
        driver: &FakeDriver,
        seconds: u32,
        each: impl Fn(u32) -> (u32, [u32; 2]),
    ) -> (u32, u32) {
        let sharp = &shared.sharp_text;
        let (mut own, mut resting) = (0, 0);
        let mut opened = None;
        for second in 0..seconds {
            let (shows, makes) = each(second);
            let now = (driver.size.get(), shared.effective_fps());
            if opened.replace(now) != Some(now) {
                sharp.encoder_opened("h264_amf", now.1, false, driver.now());
            }
            let fps = now.1;
            own += u32::from(now.0 == Some(OWN));
            resting += u32::from(fps == 60);
            let can = makes[usize::from(now.0 == Some(OWN))];
            let encoded = can.min(shows).min(fps);
            for n in 1..=encoded {
                let at = driver.now() + secs(1.0) * n / encoded;
                crate::sharp_text::count(
                    shared,
                    shows * n / encoded - shows * (n - 1) / encoded,
                    1,
                );
                let count = sharp.shown_so_far();
                let planned = shared.planned_fps();
                let mut picture = shared.picture.lock();
                picture
                    .picture_came_or(at, fps, count, |few| sharp.gives_way(few, fps, planned, at));
            }
            look(shared, driver);
            let mut picture = shared.picture.lock();
            picture.reported(driver.now());
        }
        (own, resting)
    }

    #[test]
    fn smoother_gives_up_the_sharp_text_before_its_frame_rate() {
        let on_sleep = |_| {};
        let normal = (1700, 1116);
        // Twenty minutes: the size at the end, at most so many seconds at 60.
        for (shows, makes, size, rests) in [
            (120, [109, 73], normal, 70),
            (120, [120, 93], normal, 0),
            (120, [120, 117], OWN, 0),
            // A game: just enough for Smoother, and just too few.
            (100, [109, 73], normal, 70),
            (91, [109, 73], normal, 70),
            (89, [109, 73], OWN, 1200),
            (80, [109, 73], OWN, 1200),
            // Not even at the smaller size: then the sharp text.
            (120, [85, 58], OWN, 1200),
            // Too slow for that at 60 as well.
            (120, [70, 50], normal, 1200),
            // A film: the PC isn't the reason.
            (24, [120, 120], OWN, 1200),
        ] {
            let (shared, driver) = sharp_for_ipad_1(&on_sleep);
            with_smoother(&shared);
            start(&shared, &driver);
            let (_, resting) = seconds_of_smoother(&shared, &driver, 1200, |_| (shows, makes));
            assert_eq!(driver.size.get(), Some(size), "{shows} {makes:?}");
            assert!(resting <= rests, "{shows} {makes:?}: {resting} s");
            assert!(driver.sets.borrow().len() <= 4, "{shows} {makes:?}");
        }
    }

    /// An hour of work with Smoother, with ten quiet seconds in every two
    /// minutes. In the last five of each `every` seconds the card manages 60
    /// at any size.
    #[test]
    fn an_hour_with_smoother_is_mostly_sharp_on_a_fast_pc() {
        let on_sleep = |_| {};
        let hour = |every: Option<u32>, makes| {
            let (shared, driver) = sharp_for_ipad_1(&on_sleep);
            with_smoother(&shared);
            start(&shared, &driver);
            let (own, resting) = seconds_of_smoother(&shared, &driver, 3600, |second| {
                let shows = if second % 120 < 110 { 120 } else { 0 };
                let bad = every.is_some_and(|every| second % every >= every - 5);
                (shows, if bad { [60, 60] } else { makes })
            });
            let changes = driver.sets.borrow().len();
            (own, resting, changes)
        };
        // At most so many seconds at 60: as many as without the sharp text.
        for (every, rests) in [
            (None, 0),
            (Some(1810), 60),
            (Some(610), 330),
            (Some(310), 700),
            (Some(250), 800),
        ] {
            let (own, resting, changes) = hour(every, [120, 117]);
            let seen = format!("{every:?}: {own} s sharp, {resting} s at 60, {changes} changes");
            assert!(own > 2800 && resting <= rests && changes <= 3, "{seen}");
        }
        // One that is too slow for it tries again after 10 and 30 minutes.
        let (own, resting, changes) = hour(None, [109, 73]);
        assert!(own < 150 && resting <= 70, "{own} s sharp, {resting} at 60");
        assert_eq!(changes, 6);
    }

    /// A film with a resolution of its own has no size the display could give
    /// up, so Smoother rests as at any other.
    #[test]
    fn smoother_rests_for_a_film_at_its_own_resolution() {
        let on_sleep = |_| {};
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        with_smoother(&shared);
        start(&shared, &driver);
        seconds_of_smoother(&shared, &driver, 60, |_| (120, [120, 117]));
        driver.size.set(Some((1920, 1080)));
        shared.sharp_text.begin();
        let film = seconds_of_smoother(&shared, &driver, 600, |_| (30, [120, 117]));
        assert!(film.1 > 550, "{film:?}");
        // The same while the desktop is away.
        driver.size.set(Some(OWN));
        look(&shared, &driver);
        away(&shared).store(true, Ordering::Relaxed);
        shared.sharp_text.begin();
        let film = seconds_of_smoother(&shared, &driver, 600, |_| (30, [120, 117]));
        assert!(film.1 > 550, "{film:?}");
    }

    /// The display has the iPad's own pixels already, chosen as such.
    #[test]
    fn a_text_size_picked_at_the_ipad_s_own_pixels_can_fall_back_too() {
        let on_sleep = |_| {};
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        crate::capture::choose_vdd_resolution(&shared, OWN);
        driver.steps.set(Some(1));
        start(&shared, &driver);
        assert_eq!(*driver.sets.borrow(), [OWN]);
        pick(&shared, &driver, TextSize::Normal);
        let text = Some(TextSize::Normal);
        assert_eq!(shown(&shared), ((1700, 1116), text, text));
    }

    #[test]
    fn a_scale_set_in_windows_stays_and_is_that_ipad_s() {
        let on_sleep = |_| {};
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        start(&shared, &driver);
        driver.step.set(3);
        look(&shared, &driver);
        let saved = |shared: &SharedControl| shared.vdd_resolutions.lock().saved(1);
        assert_eq!(saved(&shared), None, "it may be on its way");
        for _ in 0..3 {
            look(&shared, &driver);
        }
        let bigger = Some(TextSize::Bigger);
        assert_eq!(shown(&shared), (OWN, bigger, None), "the nearest");
        let menu = crate::capture::vdd_resolution_menu(&shared).unwrap();
        assert_eq!((menu.text, menu.saved_text), (bigger, None));
        assert_eq!(*driver.scaled.borrow(), [2], "left alone");
        disable(&shared, &driver);
        assert_eq!(driver.step.get(), 3, "not put back");

        // Another iPad has its own; the first one gets its 175 % back.
        disconnect(&shared);
        connect_ipad(&shared, 2, (1488, 2266));
        start(&shared, &driver);
        assert_eq!(driver.step.get(), 2);
        disconnect(&shared);
        connect_ipad(&shared, 1, (1488, 2266));
        check_kept(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(driver.step.get(), 3);

        // One of the three text sizes is that text size.
        driver.step.set(4);
        look(&shared, &driver);
        look(&shared, &driver);
        assert_eq!(shown(&shared), (OWN, bigger, bigger));
        pick(&shared, &driver, TextSize::Normal);
        assert_eq!(driver.step.get(), 2);

        // A game at another size: nothing of ours.
        driver.size.set(Some((1920, 1080)));
        driver.step.set(0);
        look(&shared, &driver);
        look(&shared, &driver);
        assert_eq!(saved(&shared), None);
        assert_eq!(driver.size.get(), Some((1920, 1080)));
    }

    /// The app is ended by force while the display has its scale. The next run
    /// puts back what Windows had, unless someone set another meanwhile.
    #[test]
    fn a_scale_left_by_an_app_that_was_ended_is_put_back_unless_someone_set_another() {
        let dir = std::env::temp_dir().join(format!("eternal-scale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let noted = || dir.join(scale::RECORD).exists();
        let on_sleep = |_| {};
        // Windows had step 1, the app set step 2, and this is there after.
        for (left, sizes, put_back) in [
            (2, 4, Some(1)),
            // Fewer scales at a smaller size: 2 is the app's own still.
            (2, 1, Some(1)),
            (3, 4, None),
            (0, 4, None),
        ] {
            let (shared, driver) = sharp_for_ipad_1(&on_sleep);
            scale::open(&shared, &dir);
            start(&shared, &driver);
            assert_eq!(*driver.scaled.borrow(), [2]);
            assert!(noted());

            // The next run. This iPad has pixels, not a text size.
            let (shared, driver) = sharp_for_ipad_1(&on_sleep);
            shared.vdd_resolutions.lock().normal_text = false;
            scale::open(&shared, &dir);
            driver.step.set(left);
            driver.steps.set(Some(sizes));
            assert!(noted(), "until the display is on");
            start(&shared, &driver);
            assert_eq!(*driver.scaled.borrow(), Vec::from_iter(put_back), "{left}");
            assert!(!noted());
        }

        // The next run sets a text size too: what Windows had is still known.
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        scale::open(&shared, &dir);
        start(&shared, &driver);
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        scale::open(&shared, &dir);
        driver.step.set(2);
        start(&shared, &driver);
        pick(&shared, &driver, TextSize::Bigger);
        disable(&shared, &driver);
        assert_eq!(*driver.scaled.borrow(), [4, 1]);
        assert!(!noted());

        // Set in Windows just before the display is turned off.
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        scale::open(&shared, &dir);
        start(&shared, &driver);
        driver.step.set(3);
        disable(&shared, &driver);
        assert_eq!(driver.step.get(), 3);
        assert!(!noted());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pc_that_falls_behind_goes_back_to_the_smaller_size_once() {
        let on_sleep = |_| {};
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        shared
            .sharp_text
            .encoder_opened("h264_amf", 60, false, driver.now());
        start(&shared, &driver);
        let seconds = |shown, encoded| {
            for _ in 0..5 {
                crate::sharp_text::count(&shared, shown, encoded);
                look(&shared, &driver);
            }
        };
        // A game takes the graphics card twice for a while.
        for _ in 0..2 {
            for encoded in [60, 40] {
                (0..12).for_each(|_| seconds(60, encoded));
            }
            assert_eq!(*driver.sets.borrow(), [OWN]);
        }
        (0..12).for_each(|_| seconds(60, 60));
        seconds(60, 40);
        let (normal, text) = ((1700, 1116), Some(TextSize::Normal));
        assert_eq!(shown(&shared), (normal, text, text));
        assert_eq!(*driver.sets.borrow(), [OWN, normal]);
        assert_eq!(driver.step.get(), 1, "Windows' own");
        seconds(60, 60);
        assert_eq!(*driver.sets.borrow(), [OWN, normal]);
        // Picked again, it gets another try.
        pick(&shared, &driver, TextSize::Normal);
        assert_eq!(shown(&shared), (OWN, text, text));

        // So it does at the next connection.
        (0..60).for_each(|_| seconds(60, 40));
        assert_eq!(shown(&shared), (normal, text, text));
        disconnect(&shared);
        release(&shared, &driver);
        connect_ipad(&shared, 1, (1488, 2266));
        start(&shared, &driver);
        assert_eq!(shown(&shared), (OWN, text, text));

        // The graphics card is gone for good.
        shared
            .sharp_text
            .encoder_opened("libx264", 60, false, driver.now());
        look(&shared, &driver);
        assert_eq!(shown(&shared), (normal, text, text));
    }

    /// A PC that needs most of the time to convert and encode has the smaller
    /// size after nine seconds of movement, and from the start of the next
    /// connection.
    #[test]
    fn a_pc_that_is_slow_by_itself_starts_the_next_connection_smaller() {
        let on_sleep = |_| {};
        let (shared, driver) = sharp_for_ipad_1(&on_sleep);
        let sharp = &shared.sharp_text;
        sharp.encoder_opened("h264_amf", 60, false, driver.now());
        start(&shared, &driver);
        let mut looks = 0;
        while driver.size.get() == Some(OWN) {
            crate::sharp_text::count(&shared, 60, 50);
            sharp.worked(secs(0.0145) * 50);
            look(&shared, &driver);
            looks += 1;
            assert!(looks < 20, "{looks} looks");
        }
        let (normal, text) = ((1700, 1116), Some(TextSize::Normal));
        assert_eq!(shown(&shared), (normal, text, text));
        for size in [TextSize::Normal, TextSize::Bigger, TextSize::Normal] {
            pick(&shared, &driver, size);
            disconnect(&shared);
            release(&shared, &driver);
            connect_ipad(&shared, 1, (1488, 2266));
            shared.sharp_text.connected();
            start(&shared, &driver);
        }
        assert_eq!(shown(&shared), (normal, text, text));
        let sets = driver.sets.borrow();
        assert_eq!(sets.iter().filter(|size| **size == OWN).count(), 1);
    }

    /// Without an iPad nothing is encoded. That is no slow PC, whether the
    /// display is looked at meanwhile or not.
    #[test]
    fn a_connection_that_breaks_off_now_and_then_is_no_slow_pc() {
        let on_sleep = |_| {};
        for looked_at in [true, false] {
            let (shared, driver) = sharp_for_ipad_1(&on_sleep);
            shared
                .sharp_text
                .encoder_opened("h264_amf", 60, false, driver.now());
            start(&shared, &driver);
            for minute in 0..5 {
                for _ in 0..70 {
                    crate::sharp_text::count(&shared, 60, 60);
                    look(&shared, &driver);
                }
                disconnect(&shared);
                crate::sharp_text::count(&shared, 60, 0);
                if looked_at {
                    look(&shared, &driver);
                }
                connect_ipad(&shared, 1, (1488, 2266));
                shared.sharp_text.connected();
                assert_eq!(driver.size.get(), Some(OWN), "{looked_at} {minute}");
            }
        }
    }

    /// The PC's monitors are read just before the display is turned on, and
    /// have their refresh rates back once it stands, before it is shown. Not
    /// again until it is turned on again: a rate changed meanwhile stays.
    #[test]
    fn the_pcs_monitors_have_their_rates_back_once_per_start() {
        let on_sleep = |_| {};
        let shared = second_screen_selected();
        shared.desk.ask(Side::Left);
        shared.desk.done(Some(1), Side::Left, &Ok(Vec::new()));
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        shared.second_screen.lock().attaching = false;
        let start = [
            Call::Prepare,
            Call::Enable,
            Call::Settle,
            Call::MoveTo(Side::Left),
        ];
        assert_eq!(driver.calls(), start);
        assert_eq!(*driver.monitors_read.borrow(), [1]);
        assert_eq!(*driver.rates_kept.borrow(), [4]);

        turn(&shared, &driver, Orientation::Portrait);
        check_kept(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(*driver.rates_kept.borrow(), [4]);

        driver.old_list.set(true);
        let calls = turn(&shared, &driver, Orientation::Landscape);
        assert!(calls.contains(&Call::Enable), "{calls:?}");
        assert_eq!(driver.monitors_read.borrow().len(), 2);
        assert_eq!(driver.rates_kept.borrow().len(), 2);
    }

    /// An iPad the user never moved stays where Windows has it. Once moved,
    /// its screen goes back to that side each time it comes up; another
    /// iPad's doesn't.
    #[test]
    fn the_side_an_ipad_was_put_on_comes_back_with_it() {
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        put_ipad(&shared, Side::Left);
        put_ipad(&shared, Side::Above);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(
            driver.calls()[3..],
            [Call::MoveTo(Side::Above)],
            "one move, to the last side"
        );
        assert_eq!(shared.desk.asked(), None);

        for (ipad, side) in [(1, Some(Side::Above)), (2, None)] {
            let again = second_screen_selected();
            again.desk.ask(Side::Above);
            again.desk.done(Some(1), Side::Above, &Ok(Vec::new()));
            connect_ipad(&again, ipad, (1488, 2266));
            prepare_for_connected(&again);
            let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
            attach(&again, &driver, ATTACH_TIMEOUT);
            assert_eq!(
                driver.calls()[3..],
                side.map(Call::MoveTo).into_iter().collect::<Vec<_>>()
            );
        }

        // Gone before the move ran: nothing is rearranged.
        put_ipad(&shared, Side::Below);
        disconnect(&shared);
        let calls = driver.calls();
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls(), calls);
        assert_eq!(shared.desk.failed(), None, "it simply left");
    }

    /// A display kept from before stands where the last iPad's was.
    #[test]
    fn another_ipad_on_a_kept_display_goes_to_its_own_side() {
        let on_sleep = |_| {};
        for (ipad, streaming, moves) in [
            // Found kept by a start, or by the check of one still streaming.
            (2, false, vec![Call::MoveTo(Side::Left)]),
            (2, true, vec![Call::MoveTo(Side::Left)]),
            // Never moved: it stays where the display is.
            (3, false, vec![]),
            (3, true, vec![]),
            // The same iPad back, on its side already.
            (1, false, vec![]),
            (1, true, vec![]),
        ] {
            let (shared, driver) = streaming_for_ipad_1(&on_sleep);
            for (ipad, side) in [(2, Side::Left), (1, Side::Above)] {
                shared.desk.ask(side);
                shared.desk.done(Some(ipad), side, &Ok(Vec::new()));
            }
            disconnect(&shared);
            connect_ipad(&shared, ipad, (1488, 2266));
            let before = driver.calls().len();
            if streaming {
                check_kept(&shared, &driver, ATTACH_TIMEOUT);
            } else {
                attach(&shared, &driver, ATTACH_TIMEOUT);
            }
            let mut calls = driver.calls().split_off(before);
            calls.retain(|call| *call != Call::Settle);
            assert_eq!(calls, moves, "iPad {ipad}, streaming {streaming}");
        }
    }

    /// Windows may put a display on another side when its size changes.
    #[test]
    fn a_new_size_goes_back_to_the_side_the_user_chose() {
        let on_sleep = |_| {};
        for moved in [true, false] {
            let (shared, driver) = streaming_for_ipad_1(&on_sleep);
            if moved {
                shared.desk.ask(Side::Above);
                shared.desk.done(Some(1), Side::Above, &Ok(Vec::new()));
            }
            super::super::click_vdd_resolution(&shared, (1510, 992));
            let before = driver.calls().len();
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            let mut calls = vec![Call::Settle];
            calls.extend(moved.then_some(Call::MoveTo(Side::Above)));
            assert_eq!(driver.calls().split_off(before), calls);
        }
    }

    /// The button on the home page, as the window handles it.
    fn turn(shared: &SharedControl, driver: &FakeDriver, orientation: Orientation) -> Vec<Call> {
        *shared.vdd_orientation.lock() = orientation;
        settle_again(shared);
        let before = driver.calls().len();
        run(shared, driver, ATTACH_TIMEOUT, false);
        driver.calls().split_off(before)
    }

    /// A turn changes the size of the display that is on. Turning it off and
    /// on took 15 to 21 seconds.
    #[test]
    fn a_turn_only_changes_the_size() {
        let on_sleep = |_| {};
        for (picked, landscape) in [
            (None, (2266, 1488)),
            // A size chosen by hand is turned with it.
            (Some((1132, 744)), (1132, 744)),
            (Some((1920, 1080)), (1920, 1080)),
        ] {
            let (shared, driver) = streaming_for_ipad_1(&on_sleep);
            if let Some(size) = picked {
                crate::capture::click_vdd_resolution(&shared, size);
                run(&shared, &driver, ATTACH_TIMEOUT, false);
            }
            let began = driver.elapsed.get();
            let upright = (landscape.1, landscape.0);
            for (orientation, size) in [
                (Orientation::Portrait, upright),
                (Orientation::Landscape, landscape),
                (Orientation::Portrait, upright),
            ] {
                assert_eq!(turn(&shared, &driver, orientation), [Call::Settle]);
                assert_eq!(driver.size.get(), Some(size));
                assert_eq!(shared.vdd_live.lock().size, Some(size));
                assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
            }
            assert_eq!(driver.elapsed.get(), began, "nothing to wait for");
            assert_eq!(driver.toggles.borrow().len(), 1, "never turned off");
            // The text sizes are there the new way up as well.
            crate::capture::click_vdd_resolution(&shared, (992, 1510));
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            assert_eq!(driver.size.get(), Some((992, 1510)));
            assert_eq!(driver.toggles.borrow().len(), 1);
        }
    }

    /// Windows refuses the turn. The app knows how the screen stands, says
    /// so for a moment, and turns it once the iPad is back, or the PC is
    /// unlocked.
    #[test]
    fn a_refused_turn_is_tried_again() {
        use std::sync::atomic::AtomicBool;
        let on_sleep = |_| {};
        let stood = Some((2266, 1488));
        for how in ["reconnect", "restart", "press", "unlock", "lock later"] {
            let (shared, driver) = streaming_for_ipad_1(&on_sleep);
            let away = std::sync::Arc::new(AtomicBool::new(how == "unlock"));
            shared.second_screen.lock().fake_desktop_away = Some(away.clone());
            let mut now = driver.now();
            assert_eq!(next_step(&shared, now), Step::Switch);
            driver.settle_to.set(stood);
            assert_eq!(
                turn(&shared, &driver, Orientation::Portrait),
                [Call::Settle]
            );
            assert_eq!(shared.vdd_live.lock().size, stood);
            assert!(!crate::capture::stands_upright(&shared), "as it stands");
            assert_eq!(shared.desk.failed(), Some(Failed::Size));
            now = nothing_for(&shared, now, secs(5.0));
            driver.settle_to.set(None);
            let before = driver.calls().len();
            match how {
                "press" => {
                    turn(&shared, &driver, Orientation::Portrait);
                    assert_eq!(shared.desk.failed(), None);
                }
                "reconnect" | "restart" => {
                    disconnect(&shared);
                    connect_ipad(&shared, 1, (1488, 2266));
                    if how == "restart" {
                        attach(&shared, &driver, ATTACH_TIMEOUT);
                    } else {
                        note_connected(&shared, now);
                        assert_eq!(next_step(&shared, now), Step::CheckKept);
                        check_kept(&shared, &driver, ATTACH_TIMEOUT);
                    }
                }
                _ => {
                    away.store(true, Ordering::Relaxed);
                    now = nothing_for(&shared, now, secs(5.0));
                    away.store(false, Ordering::Relaxed);
                    now += DESKTOP_CHECK;
                    assert_eq!(next_step(&shared, now), Step::CheckKept, "{how}");
                    check_kept(&shared, &driver, ATTACH_TIMEOUT);
                }
            }
            assert_eq!(driver.calls().split_off(before), [Call::Settle], "{how}");
            assert_eq!(driver.size.get(), Some((1488, 2266)), "{how}");
            assert!(crate::capture::stands_upright(&shared));
            shared.second_screen.lock().switch_pending = false;
            // Turned: nothing is left to try.
            away.store(true, Ordering::Relaxed);
            now = nothing_for(&shared, now, secs(2.0));
            away.store(false, Ordering::Relaxed);
            nothing_for(&shared, now, secs(2.0));
        }
    }

    /// Windows refuses the refresh rate while the PC is locked: it is asked
    /// again once the PC is unlocked, and at the next start or pick. A
    /// refusal with the desktop there counts, and so does an undone change.
    #[test]
    fn a_rate_refused_while_the_pc_is_locked_is_tried_again() {
        use std::sync::atomic::AtomicBool;
        let on_sleep = |_| {};
        for (how, tried_again) in [
            ("unlock", true),
            ("unlock, refused again", true),
            ("restart", true),
            ("pick", true),
            ("not locked", false),
            ("undone", false),
        ] {
            let (shared, driver) = streaming_for_ipad_1(&on_sleep);
            let away = std::sync::Arc::new(AtomicBool::new(how != "not locked"));
            shared.second_screen.lock().fake_desktop_away = Some(away.clone());
            let mut now = driver.now();
            assert_eq!(next_step(&shared, now), Step::Switch);
            driver.refuses_rate.set(true);
            driver.undoes.set(how == "undone");
            turn(&shared, &driver, Orientation::Portrait);
            let refused = || shared.vdd_live.lock().refused_rate;
            assert_eq!(refused().is_none(), tried_again, "{how}");
            now = nothing_for(&shared, now, secs(5.0));

            driver.refuses_rate.set(how == "unlock, refused again");
            let before = driver.calls().len();
            match how {
                "restart" => {
                    disconnect(&shared);
                    connect_ipad(&shared, 1, (1488, 2266));
                    attach(&shared, &driver, ATTACH_TIMEOUT);
                }
                "pick" => {
                    turn(&shared, &driver, Orientation::Portrait);
                }
                _ => {
                    away.store(false, Ordering::Relaxed);
                    now += DESKTOP_CHECK;
                    let step = if tried_again {
                        Step::CheckKept
                    } else {
                        Step::Nothing
                    };
                    assert_eq!(next_step(&shared, now), step, "{how}");
                    check_kept(&shared, &driver, ATTACH_TIMEOUT);
                }
            }
            let calls = driver.calls().split_off(before);
            assert_eq!(calls == [Call::Settle], tried_again, "{how}: {calls:?}");
            let wanted = crate::capture::wanted_vdd(&shared);
            let counts = matches!(how, "unlock, refused again" | "not locked" | "undone");
            assert_eq!(refused(), wanted.filter(|_| counts), "{how}");
            // Nothing is left to try.
            shared.second_screen.lock().switch_pending = false;
            for lock in [true, false] {
                away.store(lock, Ordering::Relaxed);
                now = nothing_for(&shared, now, secs(2.0));
            }
        }
    }

    /// A turn moves one of the PC's screens and is undone. The app says so,
    /// and tries again only when the user does: not at each connection, nor
    /// once the PC is unlocked.
    #[test]
    fn a_turn_that_is_undone_waits_for_the_user() {
        use std::sync::atomic::AtomicBool;
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        let away = std::sync::Arc::new(AtomicBool::new(false));
        shared.second_screen.lock().fake_desktop_away = Some(away.clone());
        let mut now = driver.now();
        assert_eq!(next_step(&shared, now), Step::Switch);
        driver.settle_to.set(Some((2266, 1488)));
        driver.undoes.set(true);
        assert_eq!(
            turn(&shared, &driver, Orientation::Portrait),
            [Call::Settle]
        );
        assert!(!crate::capture::stands_upright(&shared), "as it stands");
        assert_eq!(shared.desk.failed(), Some(Failed::Size));
        for lock in [true, false] {
            away.store(lock, Ordering::Relaxed);
            now = nothing_for(&shared, now, secs(5.0));
        }
        for streaming in [true, false, true] {
            disconnect(&shared);
            connect_ipad(&shared, 1, (1488, 2266));
            let before = driver.calls().len();
            if streaming {
                check_kept(&shared, &driver, ATTACH_TIMEOUT);
            } else {
                attach(&shared, &driver, ATTACH_TIMEOUT);
            }
            assert_eq!(driver.calls().split_off(before), [], "{streaming}");
        }
        driver.settle_to.set(None);
        driver.undoes.set(false);
        assert_eq!(
            turn(&shared, &driver, Orientation::Portrait),
            [Call::Settle]
        );
        assert!(crate::capture::stands_upright(&shared));
    }

    /// Windows doesn't offer the size, not even with the new list: the
    /// display is turned off and on for it once, and not at each connection.
    #[test]
    fn a_size_windows_does_not_offer_is_not_tried_at_every_connection() {
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        driver.not_offered.set(true);
        driver.settle_to.set(Some((2266, 1488)));
        let calls = turn(&shared, &driver, Orientation::Portrait);
        assert!(calls.contains(&Call::Enable), "{calls:?}");
        assert!(!crate::capture::stands_upright(&shared), "as it stands");
        for streaming in [true, false] {
            disconnect(&shared);
            connect_ipad(&shared, 1, (1488, 2266));
            let before = driver.calls().len();
            if streaming {
                check_kept(&shared, &driver, ATTACH_TIMEOUT);
            } else {
                attach(&shared, &driver, ATTACH_TIMEOUT);
            }
            assert_eq!(driver.calls().split_off(before), [], "{streaming}");
        }
    }

    /// Quick presses end at the last one, with one change.
    #[test]
    fn turns_in_quick_succession_end_at_the_last() {
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        for orientation in [Orientation::Portrait, Orientation::Landscape] {
            *shared.vdd_orientation.lock() = orientation;
            settle_again(&shared);
        }
        let calls = turn(&shared, &driver, Orientation::Portrait);
        assert_eq!(calls, [Call::Settle]);
        assert_eq!(driver.size.get(), Some((1488, 2266)));
    }

    /// The driver still runs with the list of the version before, which has
    /// one way up: the first turn turns it off and on, once, with the new
    /// list. The turns after that only change the size.
    #[test]
    fn with_the_old_list_only_the_first_turn_takes_long() {
        let on_sleep = |_| {};
        for kept in [false, true] {
            let (shared, driver) = streaming_for_ipad_1(&on_sleep);
            driver.old_list.set(true);
            // Another size the same way up is in the old list too.
            crate::capture::click_vdd_resolution(&shared, (1510, 992));
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            assert_eq!(driver.toggles.borrow().len(), 1);
            let calls = if kept {
                // Turned while the iPad was away.
                disconnect(&shared);
                *shared.vdd_orientation.lock() = Orientation::Portrait;
                connect_ipad(&shared, 1, (1488, 2266));
                let before = driver.calls().len();
                attach(&shared, &driver, ATTACH_TIMEOUT);
                driver.calls().split_off(before)
            } else {
                turn(&shared, &driver, Orientation::Portrait)
            };
            assert_eq!(
                calls,
                [Call::Disable, Call::Prepare, Call::Enable, Call::Settle],
                "kept {kept}"
            );
            assert_eq!(driver.size.get(), Some((992, 1510)));
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
            for orientation in [Orientation::Landscape, Orientation::Portrait] {
                assert_eq!(turn(&shared, &driver, orientation), [Call::Settle]);
            }
        }
    }

    /// Turned while the iPad was away or the stream off: the display kept
    /// from before gets the new size when it is used again, and only then.
    #[test]
    fn a_kept_display_is_turned_when_the_ipad_is_back() {
        let on_sleep = |_| {};
        for streaming in [true, false] {
            let (shared, driver) = streaming_for_ipad_1(&on_sleep);
            disconnect(&shared);
            assert_eq!(turn(&shared, &driver, Orientation::Portrait), []);
            for after in [vec![Call::Settle], vec![]] {
                connect_ipad(&shared, 1, (1488, 2266));
                let before = driver.calls().len();
                if streaming {
                    check_kept(&shared, &driver, ATTACH_TIMEOUT);
                } else {
                    attach(&shared, &driver, ATTACH_TIMEOUT);
                }
                assert_eq!(driver.calls().split_off(before), after, "{streaming}");
                assert_eq!(driver.size.get(), Some((1488, 2266)));
                disconnect(&shared);
            }
        }
    }

    /// Two iPads, the screen turned for the first: the second gets its own
    /// size that way up, and only one with another panel, whose sizes the
    /// driver doesn't have, turns the display off and on.
    #[test]
    fn another_ipad_gets_its_own_size_the_way_the_screen_stands() {
        let on_sleep = |_| {};
        let modes = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        let restart = vec![Call::Disable, Call::Prepare, Call::Enable, Call::Settle];
        for (panel, choice, calls, size) in [
            (
                (1488, 2266),
                Some((1132, 744)),
                vec![Call::Settle],
                (744, 1132),
            ),
            // At its size already.
            ((1488, 2266), None, vec![], (1488, 2266)),
            ((1668, 2388), None, restart, (1668, 2388)),
        ] {
            let (shared, driver) = streaming_for_ipad_1(&on_sleep);
            if let Some(size) = choice {
                assert!(shared.vdd_resolutions.lock().choose(2, &modes, size));
            }
            turn(&shared, &driver, Orientation::Portrait);
            disconnect(&shared);
            connect_ipad(&shared, 2, panel);
            let before = driver.calls().len();
            check_kept(&shared, &driver, ATTACH_TIMEOUT);
            assert_eq!(driver.calls().split_off(before), calls, "{panel:?}");
            assert_eq!(driver.size.get(), Some(size));
            if calls.contains(&Call::Prepare) {
                prepare_for_connected(&shared);
            }
            assert_eq!(
                turn(&shared, &driver, Orientation::Landscape),
                [Call::Settle]
            );
            assert_eq!(driver.size.get(), Some((size.1, size.0)));
        }
    }

    /// A turn does nothing to the displays with Match the iPad off (the
    /// sizes are the driver's own), in Mirror and after a failure.
    #[test]
    fn a_turn_leaves_every_other_display_alone() {
        let on_sleep = |_| {};
        let cases: [fn(&SharedControl); 3] = [
            |shared| *shared.vdd_prepared.lock() = None,
            |shared| *shared.capture_target.lock() = CaptureTarget::PrimaryAuto,
            |shared| shared.second_screen.lock().failure = Some("proof_timeout"),
        ];
        for change in cases {
            let (shared, driver) = streaming_for_ipad_1(&on_sleep);
            change(&shared);
            assert_eq!(turn(&shared, &driver, Orientation::Portrait), []);
            assert_eq!(driver.size.get(), Some((2266, 1488)));
        }
    }

    /// Pressed while the display is still coming up: it comes up turned.
    #[test]
    fn a_turn_during_the_start_counts() {
        let shared = second_screen_selected();
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        shared.second_screen.lock().attaching = true;
        let pressed = Once::at(secs(1.0));
        let on_sleep = |elapsed| {
            pressed.run(elapsed, || {
                *shared.vdd_orientation.lock() = Orientation::Portrait;
                settle_again(&shared);
            })
        };
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls(), [Call::Prepare, Call::Enable, Call::Settle]);
        assert_eq!(driver.size.get(), Some((1488, 2266)));
    }

    /// Review r8: a click while streaming saves the choice and asks the
    /// thread that turns the display on to settle it again, which reads the
    /// saved choice when it runs. Quick clicks share one settle, at the last.
    #[test]
    fn clicks_while_streaming_settle_once_on_the_newest_choice() {
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        assert!(settle_queued(&shared));
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls()[3..], [Call::Settle]);
        assert_eq!(driver.wanted.borrow().last(), Some(&Some(mode(1510, 992))));
        assert_eq!(shared.vdd_live.lock().size, Some((1510, 992)));

        for size in [(1700, 1116), (1132, 744), (914, 600), (1920, 1080)] {
            crate::capture::click_vdd_resolution(&shared, size);
        }
        assert_eq!(
            shared.vdd_worker.queue.lock().commands.len(),
            1,
            "one settle waits"
        );
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls()[3..], [Call::Settle, Call::Settle]);
        assert_eq!(driver.wanted.borrow().last(), Some(&Some(mode(1920, 1080))));
        assert!(!settle_queued(&shared));
        assert!(
            driver.toggles.borrow().len() == 1,
            "never turned off and on"
        );
    }

    /// Review r8: iPad 1's pick waits for the display's thread; iPad 2
    /// connects meanwhile. The settle that runs is for iPad 2 and its own
    /// choice: nothing else could set iPad 1's size.
    #[test]
    fn another_ipad_attaching_while_a_pick_waits_gets_its_own_choice() {
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        let modes = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        assert!(shared.vdd_resolutions.lock().choose(2, &modes, (1132, 744)));
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        disconnect(&shared);
        connect_ipad(&shared, 2, (1488, 2266));
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls()[3..], [Call::Settle]);
        assert_eq!(
            *driver.wanted.borrow(),
            [Some(mode(2266, 1488)), Some(mode(1132, 744))]
        );
        assert_eq!(shared.vdd_live.lock().size, Some((1132, 744)));
    }

    /// Review r8: what a user who never picks a size gets is the settle at
    /// the attach, as before this PR: none mid-stream, also when the settle
    /// fell short or the saved size was refused, and none on a return.
    #[test]
    fn a_user_who_never_picks_gets_only_the_attach_settle() {
        let on_sleep = |_| {};
        let modes = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        for saved in [None, Some((1700, 1116))] {
            let shared = second_screen_selected();
            connect_ipad(&shared, 1, (1488, 2266));
            if let Some(saved) = saved {
                assert!(shared.vdd_resolutions.lock().choose(1, &modes, saved));
            }
            prepare_for_connected(&shared);
            let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
            // The best offered size: neither native nor 1700x1116.
            driver.not_offered.set(true);
            driver.settle_to.set(Some((1920, 1080)));
            attach(&shared, &driver, ATTACH_TIMEOUT);
            shared.second_screen.lock().attaching = false;
            // Windows changes the size while streaming.
            crate::capture::note_vdd_size(Publisher::live(&shared), "virtual", (800, 600));
            assert!(!settle_queued(&shared), "{saved:?}");
            // The same iPad back within the grace.
            disconnect(&shared);
            connect_ipad(&shared, 1, (1488, 2266));
            attach(&shared, &driver, ATTACH_TIMEOUT);
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            assert_eq!(
                driver.calls(),
                [Call::Prepare, Call::Enable, Call::Settle],
                "{saved:?}"
            );
        }
    }

    /// Review r8: the same iPad back within the grace with a size picked
    /// before its attach: the attach that keeps the display settles it
    /// again with that size.
    #[test]
    fn a_pick_before_the_same_ipads_attach_is_settled() {
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        disconnect(&shared);
        connect_ipad(&shared, 1, (1488, 2266));
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        attach(&shared, &driver, ATTACH_TIMEOUT);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls()[3..], [Call::Settle]);
        assert_eq!(driver.wanted.borrow().last(), Some(&Some(mode(1510, 992))));
        assert!(!settle_queued(&shared));
    }

    /// The stream as it runs on the second screen: what a click must leave
    /// alone, unless the driver had to be turned off and on.
    fn stream_state(shared: &SharedControl) -> (bool, bool, bool, VddStatus) {
        let state = shared.second_screen.lock();
        let status = *shared.vdd_status.lock();
        (
            state.switch_pending,
            state.proving.is_some(),
            state.proven.is_some(),
            status,
        )
    }

    /// The stream has moved onto the second screen and it proved itself.
    fn moved_on(shared: &SharedControl) {
        let mut state = shared.second_screen.lock();
        state.switch_pending = false;
        state.proving = None;
        state.proven = Some((1, ((0, 1), "virtual".to_string())));
    }

    /// Review r8, r10, r12: a size set in Windows' display settings while
    /// streaming is left alone and not saved. A click on the saved size then
    /// sets it, and only that: no pipeline restart, the proof kept. The
    /// size Windows set, outside the list, can't be picked.
    #[test]
    fn a_size_set_in_windows_is_left_alone_and_not_saved() {
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        moved_on(&shared);
        let streaming = stream_state(&shared);
        let calls = driver.calls().len();
        driver.size.set(Some((1920, 1080)));
        crate::capture::note_vdd_size(Publisher::live(&shared), "virtual", (1920, 1080));
        assert_eq!(shared.vdd_resolutions.lock().choices.chosen(1), None);
        assert!(!settle_queued(&shared));
        assert_eq!(driver.calls().len(), calls, "left alone");
        crate::capture::click_vdd_resolution(&shared, (2266, 1488));
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.sets.borrow().last(), Some(&(2266, 1488)));
        assert_eq!(
            stream_state(&shared),
            streaming,
            "no restart, the proof kept"
        );

        // At 800x600, outside the list: shown, not offered.
        driver.size.set(Some((800, 600)));
        crate::capture::note_vdd_size(Publisher::live(&shared), "virtual", (800, 600));
        let calls = driver.calls().len();
        crate::capture::click_vdd_resolution(&shared, (800, 600));
        assert!(!settle_queued(&shared));
        assert_eq!(shared.vdd_resolutions.lock().choices.chosen(1), None);
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls().len(), calls + 1);
        assert_eq!(driver.size.get(), Some((1510, 992)));
        assert_eq!(driver.toggles.borrow().len(), 1, "no restart");
        assert_eq!(stream_state(&shared), streaming);
    }

    /// Review r10, the reviewer's case: the second screen showed no picture
    /// and falls back; a click meanwhile, or while it is released, never
    /// turns it on again: its request only settles a display that is
    /// attached and streaming.
    #[test]
    fn a_click_never_turns_a_failed_or_released_second_screen_on() {
        let on_sleep = |_| {};
        // Falling back: no settle is queued, and one queued before does
        // nothing once the failure is recorded.
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        crate::capture::click_vdd_resolution(&shared, (1700, 1116));
        assert!(shared
            .vdd_worker
            .queue
            .lock()
            .commands
            .contains(&Command::Settle));
        *shared.vdd_status.lock() = VddStatus::Failed;
        shared.second_screen.lock().failure = Some("no_frames");
        send(&shared, Command::Fallback("no_frames"));
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        assert_eq!(
            shared.vdd_worker.queue.lock().commands.len(),
            2,
            "nothing more queued"
        );
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(*shared.vdd_output.lock(), None);
        assert_eq!(
            driver.calls()[3..]
                .iter()
                .filter(|call| matches!(call, Call::Prepare | Call::Enable))
                .count(),
            0
        );
        // The settle queued before the failure runs after it: nothing.
        let calls = driver.calls();
        assert_eq!(
            calls[3..],
            [Call::Report(Failure::Unproven("no_frames")), Call::Disable]
        );
        send(&shared, Command::Settle);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls(), calls);

        // Released after its viewer left: a click then queues nothing, and
        // one queued just before runs after the release and does nothing.
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        shared.second_screen.lock().release_requested = true;
        disconnect(&shared);
        crate::capture::click_vdd_resolution(&shared, (914, 600));
        let mut queue = shared.vdd_worker.queue.lock();
        queue.commands.push_front(Command::Release);
        drop(queue);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(*shared.vdd_output.lock(), None);
        assert_eq!(driver.calls()[3..], [Call::Disable]);
    }

    /// What the transport does with a step, then the worker's turn.
    fn tick(shared: &SharedControl, driver: &FakeDriver) -> Step {
        let step = next_step(shared, driver.now());
        match step {
            Step::Attach => send(shared, Command::Attach),
            Step::CheckKept => send(shared, Command::CheckKept),
            _ => {}
        }
        run(shared, driver, ATTACH_TIMEOUT, false);
        step
    }

    fn extended(_: Duration) -> Vec<OutputInfo> {
        vec![output("panel", true), output("virtual", false)]
    }

    fn paths(outputs: &[OutputInfo]) -> Vec<crate::vdd_snapshot::ActivePath> {
        fake_paths(outputs)
    }

    fn connect_and_attach(shared: &SharedControl, driver: &FakeDriver) {
        connect_viewer(shared);
        note_connected(shared, driver.now());
        assert_eq!(tick(shared, driver), Step::Attach);
    }

    fn assert_streams(shared: &SharedControl, driver: &FakeDriver, name: &str) {
        assert_eq!(shared.vdd_output.lock().as_deref(), Some(name));
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        assert_eq!(remembered_failure(shared), None);
        assert_eq!(tick(shared, driver), Step::Switch);
    }

    // The dock's monitor is missing in the snapshot taken before Enable.
    // Windows lists it again while the tablet's display is still starting.
    // Both outputs have a new name. Only one has the virtual target.
    #[test]
    fn a_returning_physical_monitor_is_never_used_as_the_tablets_display() {
        let desk = |name, primary, left, width, height| OutputInfo {
            left,
            width,
            height,
            ..output(name, primary)
        };
        for virtual_name in [r"\\.\DISPLAY10", r"\\.\DISPLAY15"] {
            let shared = second_screen_selected();
            let screens = |elapsed: Duration| {
                if elapsed < secs(1.0) {
                    return vec![
                        desk(r"\\.\DISPLAY1", true, 0, 2560, 1600),
                        desk(r"\\.\DISPLAY3", false, 2560, 3840, 2160),
                    ];
                }
                let mut listed = vec![
                    desk(r"\\.\DISPLAY3", true, 0, 3840, 2160),
                    desk(r"\\.\DISPLAY1", false, -2560, 2560, 1600),
                    desk(r"\\.\DISPLAY2", false, 3840, 1920, 1080),
                ];
                if elapsed >= secs(2.0) {
                    listed.push(desk(virtual_name, false, 5760, 1640, 2360));
                }
                listed
            };
            let read = |elapsed| {
                let mut active = paths(&screens(elapsed));
                for path in &mut active {
                    path.virtual_display = path.source == virtual_name;
                }
                Some(active)
            };
            let driver = FakeDriver {
                screens: Some(&screens),
                paths: Some(&read),
                ..FakeDriver::new(secs(1.0), None, &|_| {})
            };
            connect_and_attach(&shared, &driver);
            assert_streams(&shared, &driver, virtual_name);
            assert!(driver.elapsed.get() >= secs(2.0));
            assert_eq!(driver.calls(), [Call::Prepare, Call::Enable, Call::Settle]);
        }
    }

    #[test]
    fn recognized_display_already_extended_after_enable() {
        for cached in [false, true] {
            let shared = second_screen_selected();
            let reads = RefCell::new(Vec::new());
            let read = |elapsed: Duration| {
                reads.borrow_mut().push(elapsed);
                Some(paths(&extended(elapsed)))
            };
            let driver = FakeDriver {
                screens: Some(&extended),
                paths: Some(&read),
                enable_already_done: cached,
                ..FakeDriver::new(secs(1.0), None, &|_| {})
            };
            if cached {
                *shared.vdd_output.lock() = Some("previous-name".into());
            }
            connect_and_attach(&shared, &driver);
            assert_streams(&shared, &driver, "virtual");
            let finished = if cached { Duration::ZERO } else { secs(1.0) };
            assert_eq!(driver.elapsed.get(), finished);
            if cached {
                assert_eq!(*reads.borrow(), [Duration::ZERO; 3]);
                assert_eq!(driver.calls(), [Call::Prepare, Call::Settle]);
            } else {
                assert_eq!(*reads.borrow(), [Duration::ZERO, finished]);
                assert_eq!(driver.calls(), [Call::Prepare, Call::Enable, Call::Settle]);
            }
            // The PC's monitors have the rates this display left them.
            assert!(driver.monitors_read.borrow().is_empty());
            assert!(driver.rates_kept.borrow().is_empty());
        }
    }

    #[test]
    fn recognized_display_uses_the_vdd_target_after_names_are_reassigned() {
        // Both names were already present. Windows exchanges the target
        // behind them while the task runs.
        let screens = |_: Duration| {
            let mut dock = output("dock", false);
            dock.left = 1920;
            vec![output("panel", true), output("virtual", false), dock]
        };
        let read = |elapsed: Duration| {
            let mut active = paths(&screens(elapsed));
            if !elapsed.is_zero() {
                active[1].virtual_display = false;
                active[2].virtual_display = true;
            }
            Some(active)
        };
        let driver = FakeDriver {
            screens: Some(&screens),
            paths: Some(&read),
            ..FakeDriver::new(secs(1.0), None, &|_| {})
        };
        let shared = second_screen_selected();
        connect_and_attach(&shared, &driver);
        assert_streams(&shared, &driver, "dock");
        assert_eq!(driver.elapsed.get(), secs(1.0));
    }

    /// The attach failed for good: the display is off again, and capture
    /// stays on the PC's own screen.
    fn assert_timed_out(shared: &SharedControl, driver: &FakeDriver) {
        assert!(shared.vdd_output.lock().is_none());
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert_eq!(remembered_failure(shared), Some("attach_timeout"));
        assert_eq!(driver.calls().last(), Some(&Call::Disable));
    }

    /// A clean start takes the display only once Windows lists the virtual
    /// display's own path with it, never by a name that is new.
    #[test]
    fn recognized_display_clean_start_waits_for_the_virtual_displays_own_path() {
        let screens = |elapsed| {
            if elapsed < secs(2.0) {
                vec![output("panel", true)]
            } else {
                extended(elapsed)
            }
        };
        let stale = |_: Duration| Some(paths(&[output("panel", true)]));
        let unread = |_: Duration| None;
        let empty = |_: Duration| Some(Vec::new());
        let not_virtual = |elapsed: Duration| {
            let mut active = paths(&screens(elapsed));
            active.iter_mut().for_each(|p| p.virtual_display = false);
            Some(active)
        };
        let reads: [IdentityRead; 4] = [&unread, &empty, &stale, &not_virtual];
        for read in reads {
            let shared = second_screen_selected();
            let driver = FakeDriver {
                screens: Some(&screens),
                paths: Some(read),
                ..FakeDriver::new(secs(1.0), None, &|_| {})
            };
            connect_and_attach(&shared, &driver);
            assert_timed_out(&shared, &driver);
        }
        let read = |elapsed| Some(paths(&screens(elapsed)));
        let shared = second_screen_selected();
        let driver = FakeDriver {
            screens: Some(&screens),
            paths: Some(&read),
            ..FakeDriver::new(secs(1.0), None, &|_| {})
        };
        connect_and_attach(&shared, &driver);
        assert_streams(&shared, &driver, "virtual");
        assert!(driver.elapsed.get() >= secs(2.0));
        assert_eq!(driver.calls(), [Call::Prepare, Call::Enable, Call::Settle]);
    }

    #[test]
    fn recognized_display_failed_confirmation_waits_for_the_virtual_displays_own_path() {
        let mut cloned = output("virtual", false);
        cloned.left = 0;
        for virtual_path in [true, false] {
            for after in [
                vec![output("panel", true)],
                vec![output("virtual", true), output("panel", false)],
                vec![output("panel", true), cloned.clone()],
                vec![
                    output("panel", true),
                    output("virtual", false),
                    output("virtual", false),
                ],
            ] {
                // From 2 s the display is back under another name.
                let screens = |elapsed: Duration| {
                    if elapsed.is_zero() {
                        extended(elapsed)
                    } else if elapsed < secs(2.0) {
                        after.clone()
                    } else {
                        vec![output("panel", true), output("new-name", false)]
                    }
                };
                let read = |elapsed: Duration| {
                    let mut active = paths(&screens(elapsed));
                    if elapsed >= secs(2.0) {
                        active[1].virtual_display = virtual_path;
                    }
                    Some(active)
                };
                let driver = FakeDriver {
                    screens: Some(&screens),
                    paths: Some(&read),
                    ..FakeDriver::new(secs(1.0), None, &|_| {})
                };
                let shared = second_screen_selected();
                connect_and_attach(&shared, &driver);
                if virtual_path {
                    assert_streams(&shared, &driver, "new-name");
                    assert!(driver.elapsed.get() >= secs(2.0));
                } else {
                    assert_timed_out(&shared, &driver);
                }
            }
        }
    }

    /// A display as `DXGI` lists it.
    fn listed_at(name: &str, primary: bool, left: i32, (width, height): (u32, u32)) -> OutputInfo {
        OutputInfo {
            left,
            width,
            height,
            ..output(name, primary)
        }
    }

    /// The virtual display's GDI name on the PC in the field.
    const VDD_NAME: &str = r"\\.\DISPLAY89";
    const IPAD_SIZE: (u32, u32) = (2420, 1668);
    const MONITOR_SIZE: (u32, u32) = (1920, 1080);

    /// The paths behind `outputs`, the one named [`VDD_NAME`] the virtual
    /// display's.
    fn field_paths(outputs: &[OutputInfo]) -> Vec<crate::vdd_snapshot::ActivePath> {
        let mut active = paths(outputs);
        for (path, output) in active.iter_mut().zip(outputs) {
            path.virtual_display = output.device_name == VDD_NAME;
        }
        active
    }

    /// The PC in the field with `monitors` side by side: before the Enable,
    /// once Windows made the virtual display primary and renamed every
    /// monitor, and once the PC's primary display is back.
    struct Field {
        monitors: usize,
        /// When the primary display was put back, and how long `DXGI`
        /// lists the displays as they were after that.
        kept_at: Cell<Option<Duration>>,
        lag: Duration,
    }

    impl Field {
        fn new(monitors: usize, lag: Duration) -> Self {
            Self {
                monitors,
                kept_at: Cell::new(None),
                lag,
            }
        }

        /// Before the Enable: `\\.\DISPLAY2`, ... with the first primary.
        fn before(&self) -> Vec<OutputInfo> {
            (0..self.monitors)
                .map(|i| {
                    let name = format!(r"\\.\DISPLAY{}", i + 2);
                    listed_at(&name, i == 0, 1920 * i as i32, MONITOR_SIZE)
                })
                .collect()
        }

        /// What the read before the Enable gives: by adapter and target.
        fn arranged(&self) -> Vec<Screen> {
            (0..self.monitors)
                .map(|i| Screen {
                    id: (7, 100 + i as u32),
                    ipad: false,
                    left: 1920 * i as i32,
                    top: 0,
                    width: 1920,
                    height: 1080,
                })
                .collect()
        }

        /// The virtual display at the corner, the monitors now
        /// `\\.\DISPLAY1`, ... to its right.
        fn made_primary(&self) -> Vec<OutputInfo> {
            let mut outputs = vec![listed_at(VDD_NAME, true, 0, IPAD_SIZE)];
            outputs.extend((0..self.monitors).map(|i| {
                let name = format!(r"\\.\DISPLAY{}", i + 1);
                listed_at(&name, false, 2420 + 1920 * i as i32, MONITOR_SIZE)
            }));
            outputs
        }

        /// Every screen moved together: the first monitor at the corner.
        fn kept(&self) -> Vec<OutputInfo> {
            let mut outputs = self.made_primary();
            for output in &mut outputs {
                output.left -= 2420;
                output.is_primary = output.left == 0;
            }
            outputs
        }

        fn outputs(&self, elapsed: Duration, paths: bool) -> Vec<OutputInfo> {
            match self.kept_at.get() {
                _ if elapsed < secs(1.0) => self.before(),
                Some(at) if paths || elapsed >= at + self.lag => self.kept(),
                _ => self.made_primary(),
            }
        }
    }

    /// Field data (mainpc): one 500 Hz monitor, `\\.\DISPLAY2`. As the
    /// Enable added the virtual display for the iPad, Windows made it the
    /// primary display, `\\.\DISPLAY89` at the corner, and renamed the
    /// monitor `\\.\DISPLAY1`, beside it. A name not there before isn't the
    /// virtual display: the monitor was captured as the second screen. Now
    /// only the virtual display's own path is, once the monitor is the
    /// primary display again, however long `DXGI` takes to show that, with
    /// one or more monitors.
    #[test]
    fn a_monitor_windows_renames_as_it_makes_the_virtual_display_primary_is_never_taken() {
        for monitors in [1, 2, 3] {
            for lag in [Duration::ZERO, secs(0.5), secs(3.0)] {
                let field = Field::new(monitors, lag);
                let clock = Cell::new(Duration::ZERO);
                let on_sleep = |elapsed| clock.set(elapsed);
                let screens = |elapsed| field.outputs(elapsed, false);
                let read = |elapsed| Some(field_paths(&field.outputs(elapsed, true)));
                let keep = |before: &[Screen], _: &dyn Fn() -> bool| {
                    assert_eq!(before, field.arranged());
                    field.kept_at.set(Some(clock.get()));
                    Ok(true)
                };
                let driver = FakeDriver {
                    screens: Some(&screens),
                    paths: Some(&read),
                    arranged: Some(field.arranged()),
                    keeps_primary: Some(&keep),
                    ..FakeDriver::new(secs(1.0), None, &on_sleep)
                };
                let shared = second_screen_selected();
                connect_and_attach(&shared, &driver);
                assert_streams(&shared, &driver, VDD_NAME);
                let kept = driver.primary_kept.borrow();
                assert_eq!(kept.len(), 1, "once");
                assert_eq!(kept[0].1, field.arranged());
                assert!(driver.elapsed.get() >= kept[0].0 + lag);
                assert_eq!(driver.calls(), [Call::Prepare, Call::Enable, Call::Settle]);
            }
        }
    }

    /// Windows lists the renamed monitor before the virtual display's path:
    /// the monitor is not taken meanwhile.
    #[test]
    fn a_renamed_monitor_listed_before_the_virtual_displays_path_is_not_taken() {
        let screens = |elapsed| {
            if elapsed < secs(1.0) {
                vec![listed_at(r"\\.\DISPLAY2", true, 0, MONITOR_SIZE)]
            } else {
                vec![
                    listed_at(r"\\.\DISPLAY1", true, 0, MONITOR_SIZE),
                    listed_at(VDD_NAME, false, 1920, IPAD_SIZE),
                ]
            }
        };
        let read = |elapsed: Duration| {
            let mut active = field_paths(&screens(elapsed));
            if elapsed < secs(4.0) {
                // The virtual display isn't on yet; the monitor's renamed.
                active.retain(|path| !path.virtual_display);
            }
            Some(active)
        };
        let driver = FakeDriver {
            screens: Some(&screens),
            paths: Some(&read),
            ..FakeDriver::new(secs(1.0), None, &|_| {})
        };
        let shared = second_screen_selected();
        connect_and_attach(&shared, &driver);
        assert_streams(&shared, &driver, VDD_NAME);
        assert!(driver.elapsed.get() >= secs(4.0));
        assert!(driver.primary_kept.borrow().is_empty());
    }

    /// Windows made the virtual display primary and the PC's primary display
    /// can't be put back, or the desktop is a copy: the renamed monitor is
    /// never taken. After a change refused or not held nothing more is
    /// tried; while the screens are not the PC's as before and the display
    /// beside them, nothing is changed and the read is tried again. The
    /// display goes off once the wait is out, as for one that never came.
    #[test]
    fn a_primary_that_is_not_put_back_ends_as_a_display_that_never_came() {
        let field = Field::new(1, Duration::ZERO);
        let made_primary = |elapsed| field.outputs(elapsed, false);
        let mut cloned = field.made_primary();
        cloned[1].left = 0;
        let cloned = |elapsed| {
            if elapsed < secs(1.0) {
                field.before()
            } else {
                cloned.clone()
            }
        };
        type Screens<'a> = &'a dyn Fn(Duration) -> Vec<OutputInfo>;
        let layouts: [Screens; 2] = [&made_primary, &cloned];
        for screens in layouts {
            for (answer, once) in [
                (Err(NotMoved::Refused(1610)), true),
                (Err(NotMoved::PutBack), true),
                (Err(NotMoved::Stuck(87)), true),
                (Err(NotMoved::OtherScreens), true),
                (Err(NotMoved::NotExtended), false),
                (Ok(false), false),
            ] {
                let read = |elapsed| Some(field_paths(&screens(elapsed)));
                let keep = |_: &[Screen], _: &dyn Fn() -> bool| answer;
                let driver = FakeDriver {
                    screens: Some(screens),
                    paths: Some(&read),
                    arranged: Some(field.arranged()),
                    keeps_primary: Some(&keep),
                    ..FakeDriver::new(secs(1.0), None, &|_| {})
                };
                let shared = second_screen_selected();
                connect_and_attach(&shared, &driver);
                assert_timed_out(&shared, &driver);
                let tries = driver.primary_kept.borrow().len();
                if once {
                    assert_eq!(tries, 1, "{answer:?}");
                } else {
                    assert!(tries > 1, "{answer:?}");
                }
            }
        }
        // Without the screens from before the Enable, nothing is tried.
        let read = |elapsed| Some(field_paths(&made_primary(elapsed)));
        let driver = FakeDriver {
            screens: Some(&made_primary),
            paths: Some(&read),
            keeps_primary: Some(&|_, _| Ok(true)),
            ..FakeDriver::new(secs(1.0), None, &|_| {})
        };
        let shared = second_screen_selected();
        connect_and_attach(&shared, &driver);
        assert_timed_out(&shared, &driver);
        assert!(driver.primary_kept.borrow().is_empty());
    }

    /// The virtual display was on before this Enable: the screens read then
    /// had it, so its place is not changed, whatever Windows does.
    #[test]
    fn a_display_on_before_the_enable_is_never_moved_for_the_primary() {
        let field = Field::new(1, Duration::ZERO);
        let screens = |elapsed| {
            if elapsed < secs(1.0) {
                field.kept()
            } else {
                field.made_primary()
            }
        };
        let read = |elapsed| Some(field_paths(&screens(elapsed)));
        let driver = FakeDriver {
            screens: Some(&screens),
            paths: Some(&read),
            arranged: Some(field.arranged()),
            keeps_primary: Some(&|_, _| Ok(true)),
            ..FakeDriver::new(secs(1.0), None, &|_| {})
        };
        let shared = second_screen_selected();
        connect_and_attach(&shared, &driver);
        assert_timed_out(&shared, &driver);
        assert!(driver.primary_kept.borrow().is_empty());
    }

    /// A Stop or mode change while the virtual display is primary ends the
    /// wait before anything else is read or changed, even between the
    /// listing and the change.
    #[test]
    fn a_mode_change_while_the_display_is_primary_changes_nothing_more() {
        for between in [false, true] {
            let field = Field::new(1, Duration::ZERO);
            let shared = second_screen_selected();
            let switched_at = Cell::new(None);
            let switch = |elapsed: Duration| {
                if switched_at.get().is_none() {
                    *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
                    switched_at.set(Some(elapsed));
                }
            };
            let on_sleep = |elapsed| {
                if !between && elapsed >= secs(3.0) {
                    switch(elapsed);
                }
            };
            let screens = |elapsed| field.outputs(elapsed, false);
            let read = |elapsed: Duration| {
                if between && elapsed >= secs(1.0) {
                    switch(elapsed);
                }
                Some(field_paths(&screens(elapsed)))
            };
            let keep = |_: &[Screen], _: &dyn Fn() -> bool| Err(NotMoved::NotExtended);
            let driver = FakeDriver {
                screens: Some(&screens),
                paths: Some(&read),
                arranged: Some(field.arranged()),
                keeps_primary: Some(&keep),
                ..FakeDriver::new(secs(1.0), None, &on_sleep)
            };
            connect_and_attach(&shared, &driver);
            assert!(shared.vdd_output.lock().is_none());
            assert_eq!(remembered_failure(&shared), None);
            let switched_at = switched_at.get().expect("switched");
            let kept = driver.primary_kept.borrow();
            assert!(kept.iter().all(|(at, _)| *at < switched_at), "{kept:?}");
            assert_eq!(kept.is_empty(), between);
            let calls = driver.calls();
            assert_eq!(calls[..2], [Call::Prepare, Call::Enable]);
            assert_eq!(calls.last(), Some(&Call::Disable));
            assert!(!calls.contains(&Call::Settle));
        }
    }

    /// Review of #488: Windows gave the name the virtual display had to a
    /// PC's monitor, as it does when it makes the display the primary one.
    /// The display is gone, back under another name, or a copy. A new Start
    /// never takes the monitor by the old name, still listed: only the
    /// virtual display's own path, one to one with the outputs and no copy,
    /// as the first attach does.
    #[test]
    fn a_reassigned_old_name_still_listed_is_never_retained() {
        let panel = output("panel", true);
        let at = |name: &str, left| OutputInfo {
            left,
            ..output(name, false)
        };
        for (outputs, vdd, streams) in [
            // Gone: the monitor has the name.
            (vec![panel.clone(), at("virtual", -1920)], None, None),
            // Back under another name.
            (
                vec![panel.clone(), at("virtual", -1920), at("new-name", 1920)],
                Some("new-name"),
                Some("new-name"),
            ),
            // A copy of the PC's screen.
            (vec![panel.clone(), at("virtual", 0)], Some("virtual"), None),
            // Still its own.
            (
                vec![panel.clone(), at("virtual", -1920)],
                Some("virtual"),
                Some("virtual"),
            ),
        ] {
            let screens = |_: Duration| outputs.clone();
            let read = |_: Duration| {
                let mut active = paths(&outputs);
                for path in &mut active {
                    path.virtual_display =
                        vdd.is_some_and(|vdd| path.source.eq_ignore_ascii_case(vdd));
                }
                Some(active)
            };
            let driver = FakeDriver {
                screens: Some(&screens),
                paths: Some(&read),
                ..FakeDriver::new(secs(1.0), None, &|_| {})
            };
            let shared = second_screen_selected();
            *shared.vdd_output.lock() = Some("virtual".into());
            connect_and_attach(&shared, &driver);
            let retained = !driver.calls().contains(&Call::Enable);
            assert_eq!(retained, streams == Some("virtual"), "{outputs:?}");
            match streams {
                Some(name) => assert_streams(&shared, &driver, name),
                None => assert_timed_out(&shared, &driver),
            }
        }
    }

    /// Review of #488: a capture restart reuses the display kept from
    /// before only on its own path. Windows gave its name to a PC's
    /// monitor: the monitor is not captured, and the second screen is
    /// started again beside the mirror.
    #[test]
    fn a_capture_restart_never_reuses_a_name_windows_gave_to_a_monitor() {
        let shared = second_screen_selected();
        let (display, dir, generation) = proven_fake_second_screen(&shared, "name-on-a-monitor");
        display.give_name_to_a_monitor(true);
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::PrimaryAuto)
        );
        assert_eq!(*shared.vdd_status.lock(), VddStatus::WaitingForClient);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review of #488: a mode change while Windows checks the move that
    /// gives the PC's primary display back. The move is not made, and the
    /// start ends as a cancelled one.
    #[test]
    fn a_mode_change_while_windows_checks_the_primary_move_moves_nothing() {
        let field = Field::new(1, Duration::ZERO);
        let shared = second_screen_selected();
        let screens = |elapsed| field.outputs(elapsed, false);
        let read = |elapsed| Some(field_paths(&field.outputs(elapsed, true)));
        let went_on = Cell::new(None);
        let keep = |_: &[Screen], go: &dyn Fn() -> bool| {
            // While Windows checks the move.
            *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
            went_on.set(Some(go()));
            Err(NotMoved::NotExtended)
        };
        let driver = FakeDriver {
            screens: Some(&screens),
            paths: Some(&read),
            arranged: Some(field.arranged()),
            keeps_primary: Some(&keep),
            ..FakeDriver::new(secs(1.0), None, &|_| {})
        };
        connect_and_attach(&shared, &driver);
        assert_eq!(went_on.get(), Some(false), "told not to go on");
        assert_eq!(driver.primary_kept.borrow().len(), 1);
        assert!(field.kept_at.get().is_none(), "never moved");
        assert!(shared.vdd_output.lock().is_none());
        assert_eq!(remembered_failure(&shared), None);
        assert_eq!(driver.calls().last(), Some(&Call::Disable));
    }

    /// Review of #488: Windows makes the display primary only by the wait's
    /// last look. The look that gives the PC's primary display back looks
    /// again at once and takes the display, instead of ending the wait.
    #[test]
    fn a_primary_given_back_at_the_last_look_is_looked_at_again() {
        for lag in [Duration::ZERO, secs(0.7), secs(3.0)] {
            let field = Field::new(1, lag);
            let last = secs(1.0) + ATTACH_TIMEOUT;
            let screens = |elapsed| {
                if elapsed < last {
                    field.before()
                } else {
                    field.outputs(elapsed, false)
                }
            };
            let read = |elapsed| {
                Some(field_paths(&if elapsed < last {
                    field.before()
                } else {
                    field.outputs(elapsed, true)
                }))
            };
            let keep = |_: &[Screen], go: &dyn Fn() -> bool| {
                assert!(go());
                field.kept_at.set(Some(last));
                Ok(true)
            };
            let driver = FakeDriver {
                screens: Some(&screens),
                paths: Some(&read),
                arranged: Some(field.arranged()),
                keeps_primary: Some(&keep),
                ..FakeDriver::new(secs(1.0), None, &|_| {})
            };
            let shared = second_screen_selected();
            connect_and_attach(&shared, &driver);
            assert_streams(&shared, &driver, VDD_NAME);
            let kept = driver.primary_kept.borrow();
            assert_eq!(kept.len(), 1);
            assert!(kept[0].0 >= last, "{kept:?}");
            assert!(driver.elapsed.get() >= last + lag);
        }
    }

    /// Review of #488: once the PC's primary display has the corner back,
    /// for now only, the iPad goes to its side unsaved: saving it would
    /// keep the corner too. Otherwise its side is saved as before.
    #[test]
    fn the_ipads_side_is_not_saved_over_a_primary_given_back_for_now() {
        for (made_primary, readback) in [(true, true), (true, false), (false, true)] {
            let field = Field::new(1, Duration::ZERO);
            let screens = |elapsed| {
                if elapsed < secs(1.0) || made_primary {
                    field.outputs(elapsed, false)
                } else {
                    field.kept()
                }
            };
            let read = |elapsed| Some(field_paths(&screens(elapsed)));
            let keep = |_: &[Screen], _: &dyn Fn() -> bool| {
                field.kept_at.set(Some(Duration::ZERO));
                if readback {
                    Ok(true)
                } else {
                    Err(NotMoved::OtherScreens)
                }
            };
            let driver = FakeDriver {
                screens: Some(&screens),
                paths: Some(&read),
                arranged: Some(field.arranged()),
                keeps_primary: Some(&keep),
                ..FakeDriver::new(secs(1.0), None, &|_| {})
            };
            let shared = second_screen_selected();
            shared.desk.ask(Side::Left);
            shared.desk.done(Some(1), Side::Left, &Ok(Vec::new()));
            connect_ipad(&shared, 1, (2420, 1668));
            note_connected(&shared, driver.now());
            assert_eq!(tick(&shared, &driver), Step::Attach);
            let side = if made_primary {
                Call::MoveForNow(Side::Left)
            } else {
                Call::MoveTo(Side::Left)
            };
            assert_eq!(
                driver.calls(),
                [Call::Prepare, Call::Enable, Call::Settle, side]
            );
            assert_eq!(
                driver.primary_kept.borrow().len(),
                usize::from(made_primary)
            );
            assert_streams(&shared, &driver, VDD_NAME);
            assert_eq!(shared.second_screen.lock().temporary_primary, made_primary);
            stand_as_before(&shared, &driver);
            assert_eq!(driver.calls().last(), Some(&side));
            put_ipad(&shared, Side::Above);
            arrange(&shared, &driver);
            let manual = if made_primary {
                Call::MoveForNow(Side::Above)
            } else {
                Call::MoveTo(Side::Above)
            };
            assert_eq!(driver.calls().last(), Some(&manual));
            assert_eq!(shared.desk.chosen(1), Some(Side::Above));
            assert!(try_disable(&shared, &driver));
            assert!(!shared.second_screen.lock().temporary_primary);
        }
    }

    #[test]
    fn recognized_display_enable_error_keeps_the_original_failure_and_cleanup() {
        for (report, switch_to_mirror) in [
            (Err("display task timed out"), false),
            (Err("display task timed out"), true),
            (Err("display task queued"), false),
            (Err("display tasks missing"), false),
            (Ok(DeviceState::NoDriver), false),
        ] {
            let shared = second_screen_selected();
            let reads = RefCell::new(Vec::new());
            let read = |elapsed: Duration| {
                reads.borrow_mut().push(elapsed);
                Some(paths(&extended(elapsed)))
            };
            let on_sleep = |elapsed| {
                if switch_to_mirror && elapsed == secs(1.0) {
                    *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
                }
            };
            let driver = FakeDriver {
                screens: Some(&extended),
                paths: Some(&read),
                enable_fails: Some(report),
                ..FakeDriver::new(secs(1.0), None, &on_sleep)
            };
            connect_and_attach(&shared, &driver);
            assert_eq!(*shared.vdd_status.lock(), VddStatus::TaskFailed);
            assert!(shared.vdd_output.lock().is_none());
            assert_eq!(remembered_failure(&shared), Some("enable_failed"));
            let mut calls = vec![
                Call::Prepare,
                Call::Enable,
                Call::Report(Failure::Enable(report)),
            ];
            let mut elapsed = driver.enable_takes;
            if report == Ok(DeviceState::NoDriver) {
                calls.push(Call::Disable);
                elapsed += MIN_TOGGLE_GAP;
            }
            assert_eq!(driver.calls(), calls);
            assert_eq!(driver.elapsed.get(), elapsed);
            assert_eq!(*reads.borrow(), [Duration::ZERO]);
        }
    }

    #[test]
    fn recognized_display_leaves_clones_ambiguous_maps_and_real_monitors_alone() {
        let mut off = output("dock", false);
        off.left = 1920;
        let mut cloned = output("virtual", false);
        cloned.left = 0;
        for (outputs, active) in [
            (vec![output("virtual", true)], vec![true]),
            (
                vec![output("virtual", true), off.clone()],
                vec![true, false],
            ),
            (vec![output("panel", true), cloned], vec![false, true]),
            (
                extended(Duration::ZERO)
                    .into_iter()
                    .chain([off.clone()])
                    .collect(),
                vec![false, true, true],
            ),
            (vec![output("panel", true), off], vec![false, false]),
            (
                vec![
                    output("panel", true),
                    output("virtual", false),
                    output("virtual", false),
                ],
                vec![false, true, false],
            ),
        ] {
            let mut inventory = paths(&outputs);
            for (p, vdd) in inventory.iter_mut().zip(active) {
                p.virtual_display = vdd;
            }
            let read = |_: Duration| Some(inventory.clone());
            let screens = |_| outputs.clone();
            let driver = FakeDriver {
                screens: Some(&screens),
                paths: Some(&read),
                ..FakeDriver::new(secs(1.0), None, &|_| {})
            };
            let shared = second_screen_selected();
            connect_and_attach(&shared, &driver);
            assert!(shared.vdd_output.lock().is_none());
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
            assert_eq!(remembered_failure(&shared), Some("attach_timeout"));
        }
    }

    #[test]
    fn recognized_display_mode_change_during_confirmation_keeps_the_new_choice() {
        for still_present in [true, false] {
            let shared = second_screen_selected();
            let read = |elapsed: Duration| {
                if !elapsed.is_zero() {
                    *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
                    let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
                    assert_eq!(
                        reconcile_virtual_display(&CaptureTarget::PrimaryAuto, &shared, generation),
                        Some(CaptureTarget::PrimaryAuto)
                    );
                    if !still_present {
                        return None;
                    }
                }
                Some(paths(&extended(elapsed)))
            };
            let driver = FakeDriver {
                screens: Some(&extended),
                paths: Some(&read),
                ..FakeDriver::new(secs(1.0), None, &|_| {})
            };
            connect_and_attach(&shared, &driver);
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Inactive);
            assert!(shared.vdd_output.lock().is_none());
            assert_eq!(remembered_failure(&shared), None);
            assert_eq!(driver.calls(), [Call::Prepare, Call::Enable, Call::Disable]);
        }
    }

    /// iPad 1 leaves; `device` connects within the grace, as the transport
    /// reports it, and the transport ticks.
    fn reconnect(
        shared: &SharedControl,
        driver: &FakeDriver,
        device: u64,
        panel: (u16, u16),
    ) -> Step {
        disconnect(shared);
        assert_eq!(tick(shared, driver), Step::Nothing, "the grace");
        connect_ipad(shared, device, panel);
        note_connected(shared, driver.now());
        tick(shared, driver)
    }

    /// Review r11: a connection within the release grace goes through the
    /// reuse rules on the real path (`note_connected`, the state machine,
    /// the worker). iPad 1 streams at 1510x992 first.
    #[test]
    fn a_connection_within_the_grace_meets_the_reuse_rules() {
        let on_sleep = |_| {};
        let modes = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        let at_1510 = || {
            let (shared, driver) = streaming_for_ipad_1(&on_sleep);
            moved_on(&shared);
            crate::capture::click_vdd_resolution(&shared, (1510, 992));
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            assert_eq!(driver.size.get(), Some((1510, 992)));
            (shared, driver)
        };

        // iPad 2 with another panel: the loaded modes lack its size, so the
        // driver is turned off and on with its modes.
        let (shared, driver) = at_1510();
        let calls = driver.calls().len();
        assert_eq!(
            reconnect(&shared, &driver, 2, (1668, 2388)),
            Step::CheckKept
        );
        assert_eq!(
            driver.calls()[calls..],
            [Call::Disable, Call::Prepare, Call::Enable, Call::Settle]
        );
        assert_eq!(driver.wanted.borrow().last(), Some(&Some(mode(2388, 1668))));

        // iPad 2 with the same panel and its own choice: its mode is set,
        // nothing turned off.
        let (shared, driver) = at_1510();
        assert!(shared.vdd_resolutions.lock().choose(2, &modes, (1132, 744)));
        let calls = driver.calls().len();
        assert_eq!(
            reconnect(&shared, &driver, 2, (1488, 2266)),
            Step::CheckKept
        );
        assert_eq!(driver.calls()[calls..], [Call::Settle]);
        assert_eq!(driver.size.get(), Some((1132, 744)));
        assert_eq!(driver.toggles.borrow().len(), 1);

        // iPad 1 back with nothing changed: nothing queued, nothing done.
        let (shared, driver) = at_1510();
        let calls = driver.calls().len();
        assert_eq!(reconnect(&shared, &driver, 1, (1488, 2266)), Step::Nothing);
        assert!(shared.vdd_worker.queue.lock().commands.is_empty());
        assert_eq!(driver.calls().len(), calls);
        assert_eq!(driver.size.get(), Some((1510, 992)));

        // iPad 1 back after its saved choice changed while it was away (the
        // app can't pick for an iPad that isn't connected: the record
        // changed, as from another copy of the app).
        let (shared, driver) = at_1510();
        disconnect(&shared);
        assert_eq!(tick(&shared, &driver), Step::Nothing);
        crate::capture::click_vdd_resolution(&shared, (914, 600));
        assert_eq!(
            shared.vdd_resolutions.lock().choices.chosen(1),
            Some((1510, 992)),
            "no click without the iPad"
        );
        assert!(shared.vdd_resolutions.lock().choose(1, &modes, (914, 600)));
        connect_ipad(&shared, 1, (1488, 2266));
        note_connected(&shared, driver.now());
        assert_eq!(tick(&shared, &driver), Step::CheckKept);
        assert_eq!(driver.size.get(), Some((914, 600)));
        assert_eq!(driver.toggles.borrow().len(), 1);
    }

    /// iPad 1 streaming at its own size, the stream moved onto it, a proof
    /// of a capture restart on it running: the setup of the r13 tests.
    fn proving_for_ipad_1(shared: &SharedControl, driver: &FakeDriver) {
        connect_ipad(shared, 1, (1488, 2266));
        prepare_for_connected(shared);
        attach(shared, driver, ATTACH_TIMEOUT);
        shared.second_screen.lock().attaching = false;
        moved_on(shared);
        start_proving(shared, 1, driver.now());
    }

    /// The transport's tick while the worker lists the displays: the proof
    /// has run out, so it records the failure and queues the fallback.
    fn expire_proof<'a>(shared: &'a SharedControl, driver: &FakeDriver) -> impl Fn() + 'a {
        let expired = driver.now() + PROVE_TIMEOUT;
        move || {
            assert_eq!(next_step(shared, expired), Step::Fallback("no_frames"));
            send(shared, Command::Fallback("no_frames"));
        }
    }

    /// Review r13, finding 1: the proof expires and the failure is recorded
    /// after `CheckKept` found the display streaming, before it claims the
    /// restart for another iPad's panel. The driver is not turned off and on
    /// for it; the fallback turns the display off, and the failure stays.
    #[test]
    fn check_kept_never_restarts_a_second_screen_that_failed_meanwhile() {
        let shared = second_screen_selected();
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        proving_for_ipad_1(&shared, &driver);
        disconnect(&shared);
        connect_ipad(&shared, 2, (1668, 2388));
        note_connected(&shared, driver.now());
        assert_eq!(next_step(&shared, driver.now()), Step::CheckKept);
        send(&shared, Command::CheckKept);
        let calls = driver.calls().len();
        let expire = expire_proof(&shared, &driver);
        driver.on_outputs.set(Some(&expire));
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(
            driver.calls()[calls..],
            [Call::Report(Failure::Unproven("no_frames")), Call::Disable],
            "only the fallback's"
        );
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        let state = shared.second_screen.lock();
        assert_eq!(state.failure, Some("no_frames"));
        assert!(!state.attaching);
    }

    /// Review r13, finding 1: a release sent after the `CheckKept` (the
    /// grace ended while it waited; the iPad was back before the worker ran,
    /// which cleared the transport's release flag) waits behind it. The
    /// check leaves the display to it: no restart, only the release.
    #[test]
    fn check_kept_leaves_the_display_to_a_release_queued_after_it() {
        let shared = second_screen_selected();
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        proving_for_ipad_1(&shared, &driver);
        disconnect(&shared);
        connect_ipad(&shared, 2, (1668, 2388));
        note_connected(&shared, driver.now());
        assert_eq!(next_step(&shared, driver.now()), Step::CheckKept);
        send(&shared, Command::CheckKept);
        send(&shared, Command::Release);
        assert!(!shared.second_screen.lock().release_requested);
        let calls = driver.calls().len();
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(
            driver.calls()[calls..],
            [Call::Disable],
            "only the release's"
        );
    }

    /// Review r13, finding 1: the same gap in `attach`'s reuse path. A
    /// start claimed for iPad 2 (another panel) finds the display kept from
    /// before; the old display's proof expires while it lists. It neither
    /// turns the driver off and on nor sets a mode.
    #[test]
    fn a_start_never_restarts_a_kept_display_that_failed_meanwhile() {
        let shared = second_screen_selected();
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        proving_for_ipad_1(&shared, &driver);
        disconnect(&shared);
        connect_ipad(&shared, 2, (1668, 2388));
        *shared.vdd_status.lock() = VddStatus::Attaching;
        shared.second_screen.lock().attaching = true;
        send(&shared, Command::Attach);
        let calls = driver.calls().len();
        let expire = expire_proof(&shared, &driver);
        driver.on_outputs.set(Some(&expire));
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(
            driver.calls()[calls..],
            [Call::Report(Failure::Unproven("no_frames")), Call::Disable],
            "only the fallback's"
        );
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
    }

    /// What #260's Windows 10 hold consists of, to show a command left it
    /// as it was.
    fn windows_10_hold(
        shared: &SharedControl,
    ) -> (VddStatus, Option<&'static str>, Windows, Option<Instant>) {
        let status = *shared.vdd_status.lock();
        let state = shared.second_screen.lock();
        (status, state.failure, state.windows, state.windows_held_at)
    }

    /// With #260: while a Windows 10 hold is in place (a failed start in
    /// its wait, or no driver), a click and a `CheckKept` (as if queued
    /// before the hold) start, restart and settle nothing, and the hold,
    /// its notices and its wait stay exactly as they were.
    #[test]
    fn a_click_and_a_kept_display_check_leave_a_windows_10_hold_alone() {
        for driver_installed in [true, false] {
            let shared = second_screen_selected();
            note_windows(&shared, Some(19045), false, driver_installed);
            connect_ipad(&shared, 1, (1488, 2266));
            if driver_installed {
                // A start whose display never attaches: held after it.
                assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
                prepare_for_connected(&shared);
                let on_sleep = |_| {};
                let never = FakeDriver::new(secs(3.0), None, &on_sleep);
                attach(&shared, &never, ATTACH_TIMEOUT);
                assert!(matches!(
                    shared.second_screen.lock().windows,
                    Windows::Failed(_)
                ));
            }
            note_connected(&shared, Instant::now());
            assert_eq!(next_step(&shared, Instant::now()), Step::Nothing);
            let held = windows_10_hold(&shared);
            // The saved failure and its wait, as a whole.
            let wait = |shared: &SharedControl| format!("{:?}", shared.second_screen.lock().memory);
            let waiting = wait(&shared);
            assert!(windows_unsupported(&shared), "held");
            let notice = windows_notice(&shared, Instant::now());
            let on_sleep = |_| {};
            let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
            crate::capture::click_vdd_resolution(&shared, (1510, 992));
            assert_eq!(settles_queued(&shared), 0, "{driver_installed}");
            note_kept_met(&shared);
            send(&shared, Command::Settle);
            send(&shared, Command::CheckKept);
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            assert!(driver.calls().is_empty(), "{:?}", driver.calls());
            assert_eq!(windows_10_hold(&shared), held, "{driver_installed}");
            assert_eq!(wait(&shared), waiting, "the wait is untouched");
            assert_eq!(windows_notice(&shared, Instant::now()), notice);
            assert_eq!(next_step(&shared, Instant::now()), Step::Nothing);
            // The click is saved for the try after the wait.
            assert_eq!(
                shared.vdd_resolutions.lock().choices.chosen(1),
                Some((1510, 992))
            );
        }
    }

    /// With #260: on Windows 10 with the driver, a second screen that
    /// attached streams, and a click settles it as on Windows 11, with no
    /// hold and no notice.
    #[test]
    fn a_click_on_windows_10_with_the_display_streaming_settles_it() {
        let shared = second_screen_selected();
        note_windows(&shared, Some(19045), false, true);
        connect_ipad(&shared, 1, (1488, 2266));
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        prepare_for_connected(&shared);
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        moved_on(&shared);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        let (calls, sets) = (driver.calls().len(), driver.sets.borrow().len());
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls()[calls..], [Call::Settle]);
        assert_eq!(driver.sets.borrow()[sets..], [(1510, 992)]);
        assert_eq!(windows_10_hold(&shared).2, Windows::Tried);
        assert!(!windows_unsupported(&shared));
        assert!(!windows_notice(&shared, Instant::now()));
        assert_eq!(shared.second_screen.lock().failure, None);
    }

    /// With #260: a Windows 10 PC whose driver ignores the host's mode list
    /// and stays at 1600x1200. The row shows that size, outside the iPad's
    /// list, greyed out; a click on a listed size is a refused set that
    /// leaves the display where it is. Neither is a failed second screen:
    /// no Windows 10 hold, no notice, no fallback.
    #[test]
    fn a_refused_size_on_windows_10_is_not_a_failed_second_screen() {
        let shared = second_screen_selected();
        note_windows(&shared, Some(19045), false, true);
        connect_ipad(&shared, 1, (1668, 2388));
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        prepare_for_connected(&shared);
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        driver.settle_to.set(Some((1600, 1200)));
        attach(&shared, &driver, ATTACH_TIMEOUT);
        moved_on(&shared);
        let menu = crate::capture::vdd_resolution_menu(&shared).unwrap();
        assert_eq!(menu.current, (1600, 1200));
        assert_eq!(menu.odd, Some((1600, 1200)), "shown, greyed out");
        crate::capture::click_vdd_resolution(&shared, (1600, 1200));
        assert_eq!(settles_queued(&shared), 0, "not offered");
        crate::capture::click_vdd_resolution(&shared, (1920, 1200));
        let calls = driver.calls().len();
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls()[calls..], [Call::Settle], "no restart");
        assert_eq!(driver.size.get(), Some((1600, 1200)), "refused");
        assert_eq!(shared.vdd_live.lock().size, Some((1600, 1200)));
        assert_eq!(
            windows_10_hold(&shared),
            (VddStatus::Active, None, Windows::Tried, None)
        );
        assert!(!windows_unsupported(&shared));
        assert!(!windows_notice(&shared, Instant::now()));
        assert!(!matches!(
            next_step(&shared, Instant::now()),
            Step::Fallback(_)
        ));
    }

    /// The worker's queued Settle commands.
    fn settles_queued(shared: &SharedControl) -> usize {
        let queue = shared.vdd_worker.queue.lock();
        queue
            .commands
            .iter()
            .filter(|command| **command == Command::Settle)
            .count()
    }

    /// Review r14: a click after the start's last look at the request and
    /// before its claim ends. The start is attached and streaming, its claim
    /// still held (the moment just before `AttachExit` runs). The click
    /// queues nothing itself; ending the claim hands it on, so the newest
    /// choice is set, once, with no further input.
    #[test]
    fn a_click_as_a_start_ends_is_handed_on_and_set_once() {
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        moved_on(&shared);
        shared.second_screen.lock().attaching = true;
        let claim = AttachExit(&shared);
        crate::capture::click_vdd_resolution(&shared, (1700, 1116));
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        assert_eq!(settles_queued(&shared), 0, "the start hands it on");
        drop(claim);
        assert_eq!(settles_queued(&shared), 1);
        let sets = driver.sets.borrow().len();
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.sets.borrow()[sets..], [(1510, 992)]);
        assert!(!settle_queued(&shared));
    }

    /// Review r14, the mirror image: a click just after the start's claim
    /// ended is queued by the click, once, and set.
    #[test]
    fn a_click_just_after_a_start_ends_is_queued_by_the_click_once() {
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        moved_on(&shared);
        shared.second_screen.lock().attaching = true;
        drop(AttachExit(&shared));
        assert_eq!(settles_queued(&shared), 0, "nothing was asked");
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        assert_eq!(settles_queued(&shared), 1);
        let sets = driver.sets.borrow().len();
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.sets.borrow()[sets..], [(1510, 992)]);
        assert!(!settle_queued(&shared));
    }

    /// Review r13, finding 1: a fresh start whose release is sent while it
    /// lists the displays (the viewer left and the mode changed meanwhile)
    /// leaves the display to it: nothing is prepared or turned on.
    #[test]
    fn a_start_leaves_the_display_to_a_release_queued_meanwhile() {
        let shared = second_screen_selected();
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        connect_ipad(&shared, 1, (1488, 2266));
        assert_eq!(next_step(&shared, driver.now()), Step::Attach);
        send(&shared, Command::Attach);
        let release = || send(&shared, Command::Release);
        driver.on_outputs.set(Some(&release));
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert!(
            !driver
                .calls()
                .iter()
                .any(|call| matches!(call, Call::Prepare | Call::Enable)),
            "{:?}",
            driver.calls()
        );
    }

    /// Review r13, finding 1: a click's `Settle` finds the grace ended while
    /// it listed the displays (the release recorded and sent): it sets no
    /// mode, and leaves the display to the release.
    #[test]
    fn a_settle_leaves_the_display_to_a_release_recorded_meanwhile() {
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        moved_on(&shared);
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        let calls = driver.calls().len();
        let sets = driver.sets.borrow().len();
        // The grace's end as `State::step` records it, while the worker lists.
        let grace_over = || {
            shared.second_screen.lock().release_requested = true;
            send(&shared, Command::Release);
        };
        driver.on_outputs.set(Some(&grace_over));
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.sets.borrow().len(), sets, "no mode set");
        assert_eq!(
            driver.calls()[calls..],
            [Call::Disable],
            "only the release's"
        );
    }

    /// Review r13, finding 1: `CheckKept` for iPad 2 (the same panel, its
    /// own saved choice) finds the grace ended while it listed: it sets no
    /// mode, and leaves the display to the release.
    #[test]
    fn check_kept_sets_no_mode_once_a_release_is_recorded() {
        let shared = second_screen_selected();
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        shared.second_screen.lock().attaching = false;
        moved_on(&shared);
        let modes = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        assert!(shared.vdd_resolutions.lock().choose(2, &modes, (1132, 744)));
        disconnect(&shared);
        connect_ipad(&shared, 2, (1488, 2266));
        note_connected(&shared, driver.now());
        assert_eq!(next_step(&shared, driver.now()), Step::CheckKept);
        send(&shared, Command::CheckKept);
        let (calls, sets) = (driver.calls().len(), driver.sets.borrow().len());
        let grace_over = || {
            shared.second_screen.lock().release_requested = true;
            send(&shared, Command::Release);
        };
        driver.on_outputs.set(Some(&grace_over));
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.sets.borrow().len(), sets, "no mode set");
        assert_eq!(
            driver.calls()[calls..],
            [Call::Disable],
            "only the release's"
        );
    }

    /// Review r13, finding 1: the same for a click's `Settle`: the failure
    /// recorded while it lists the displays means no mode is set. The
    /// click's choice stays saved for the next start.
    #[test]
    fn a_settle_never_sets_a_second_screen_that_failed_meanwhile() {
        let shared = second_screen_selected();
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        proving_for_ipad_1(&shared, &driver);
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        let calls = driver.calls().len();
        let expire = expire_proof(&shared, &driver);
        driver.on_outputs.set(Some(&expire));
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(
            driver.calls()[calls..],
            [Call::Report(Failure::Unproven("no_frames")), Call::Disable],
            "only the fallback's"
        );
        assert_eq!(*driver.sets.borrow(), [(2266, 1488)], "the start's only");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert_eq!(shared.second_screen.lock().failure, Some("no_frames"));
        // The failure ends the request; the next start asks for the choice.
        assert_eq!(
            shared.vdd_resolutions.lock().choices.chosen(1),
            Some((1510, 992))
        );
    }

    /// Review r13, finding 2, the reviewer's order: iPad 1 with no saved
    /// choice, Windows has put its display at 800x600. iPad 2 connects and a
    /// `CheckKept` is queued; iPad 1 is back before it runs and clicks its
    /// own size, queuing a `Settle` behind it. The check keeps the display
    /// for iPad 1 and leaves the click's request, so the `Settle` sets it.
    #[test]
    fn a_kept_display_check_leaves_a_waiting_click_to_its_settle() {
        let shared = second_screen_selected();
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        shared.second_screen.lock().attaching = false;
        moved_on(&shared);
        driver.size.set(Some((800, 600)));
        crate::capture::note_vdd_size(Publisher::live(&shared), "virtual", (800, 600));
        disconnect(&shared);
        connect_ipad(&shared, 2, (1668, 2388));
        note_connected(&shared, driver.now());
        assert_eq!(next_step(&shared, driver.now()), Step::CheckKept);
        send(&shared, Command::CheckKept);
        disconnect(&shared);
        connect_ipad(&shared, 1, (1488, 2266));
        crate::capture::click_vdd_resolution(&shared, (2266, 1488));
        assert!(shared.vdd_worker.queue.lock().commands.iter().eq([
            Command::CheckKept,
            Command::Settle
        ]
        .iter()));
        let (calls, sets) = (driver.calls().len(), driver.sets.borrow().len());
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls()[calls..], [Call::Settle], "no restart");
        assert_eq!(driver.sets.borrow()[sets..], [(2266, 1488)]);
        assert_eq!(driver.size.get(), Some((2266, 1488)));
        assert!(!settle_queued(&shared));
    }

    /// Review r13, finding 2: `CheckKept` settles for another reason
    /// (iPad 2, the same panel, its own saved choice) while a click of
    /// iPad 2's waits behind it. The check takes the click's request and
    /// reads the choice after it, so the click's size is set, once.
    #[test]
    fn a_kept_display_check_that_settles_sets_a_waiting_click_once() {
        let shared = second_screen_selected();
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        shared.second_screen.lock().attaching = false;
        moved_on(&shared);
        let modes = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        assert!(shared.vdd_resolutions.lock().choose(2, &modes, (1132, 744)));
        disconnect(&shared);
        connect_ipad(&shared, 2, (1488, 2266));
        note_connected(&shared, driver.now());
        assert_eq!(next_step(&shared, driver.now()), Step::CheckKept);
        send(&shared, Command::CheckKept);
        crate::capture::click_vdd_resolution(&shared, (1510, 992));
        let (calls, sets) = (driver.calls().len(), driver.sets.borrow().len());
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        assert_eq!(driver.calls()[calls..], [Call::Settle]);
        assert_eq!(driver.sets.borrow()[sets..], [(1510, 992)]);
        assert!(!settle_queued(&shared));
    }

    /// Review r12: a restart of the driver for the iPad that connected
    /// (another panel) while a proof of the old display runs: the transport
    /// ticks meanwhile, and the old proof never expires into a fallback; the
    /// display is proved afresh once it is back.
    #[test]
    fn a_restart_for_another_ipad_never_lets_the_old_proof_fall_back() {
        let shared = second_screen_selected();
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        let base = Instant::now();
        let armed = Cell::new(false);
        let steps = RefCell::new(Vec::new());
        let on_sleep = |elapsed| {
            if armed.get() {
                steps.borrow_mut().push(next_step(&shared, base + elapsed));
            }
        };
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        shared.second_screen.lock().attaching = false;
        moved_on(&shared);
        // A capture restart on it began a proof; no picture seen yet.
        start_proving(&shared, 1, driver.now());
        disconnect(&shared);
        connect_ipad(&shared, 2, (1668, 2388));
        note_connected(&shared, driver.now());
        assert_eq!(next_step(&shared, driver.now()), Step::CheckKept);
        send(&shared, Command::CheckKept);
        armed.set(true);
        run(&shared, &driver, ATTACH_TIMEOUT, false);
        armed.set(false);
        assert!(
            driver
                .calls()
                .ends_with(&[Call::Disable, Call::Prepare, Call::Enable, Call::Settle]),
            "{:?}",
            driver.calls()
        );
        let steps = steps.borrow();
        assert!(steps.len() > 100, "the transport ticked during the restart");
        assert!(
            !steps.iter().any(|step| matches!(step, Step::Fallback(_))),
            "{steps:?}"
        );
        assert_eq!(next_step(&shared, driver.now()), Step::Switch);
        assert!(shared.second_screen.lock().failure.is_none());
    }

    /// Review r12: a capture restart that reuses the display kept from
    /// before goes through `reconcile_virtual_display`, which marks it for
    /// the reuse rules: the choice changed while the stream was elsewhere.
    #[test]
    fn a_capture_restart_through_reconcile_meets_the_reuse_rules() {
        let dir =
            std::env::temp_dir().join(format!("eternal-reconcile-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shared = second_screen_selected();
        let display = fake::FakeDisplay::new(Some(Duration::ZERO), secs(1.0));
        display.install(&shared, &dir, std::time::SystemTime::now());
        assert!(display.set_enabled(true));
        connect_ipad(&shared, 1, (1488, 2266));
        prepare_for_connected(&shared);
        note_attached(&shared, "virtual".into());
        moved_on(&shared);
        let modes = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        assert!(shared
            .vdd_resolutions
            .lock()
            .choose(1, &modes, (1700, 1116)));
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        assert_eq!(
            reconcile_virtual_display(&CaptureTarget::VirtualExtended, &shared, generation),
            Some(CaptureTarget::Output("virtual".into()))
        );
        assert_eq!(next_step(&shared, Instant::now()), Step::CheckKept);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review r11: a capture restart that reuses the display kept from
    /// before (a mode switch back, a settings change) goes through the
    /// same check: nothing for the same iPad and choice.
    #[test]
    fn a_capture_restart_on_the_kept_display_meets_the_reuse_rules() {
        let on_sleep = |_| {};
        let (shared, driver) = streaming_for_ipad_1(&on_sleep);
        moved_on(&shared);
        note_kept_met(&shared);
        assert_eq!(tick(&shared, &driver), Step::Nothing);
        // The choice changed while the stream was on the mirror.
        let modes = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        assert!(shared
            .vdd_resolutions
            .lock()
            .choose(1, &modes, (1700, 1116)));
        note_kept_met(&shared);
        assert_eq!(tick(&shared, &driver), Step::CheckKept);
        assert_eq!(driver.size.get(), Some((1700, 1116)));
    }

    /// Review r1, r8: a size picked while the second screen comes up, after
    /// its modes were written, is the one settled on; one picked while the
    /// mode was being set gets a settle of its own, right after the attach.
    #[test]
    fn a_size_picked_while_the_second_screen_starts_is_set() {
        let run_attach = |pick_at: Duration, size: (u32, u32)| {
            let shared = second_screen_selected();
            connect_ipad(&shared, 7, (1488, 2266));
            // What the Windows prepare writes before the Enable.
            prepare_for_connected(&shared);
            let pick = Once::at(pick_at);
            let on_sleep = |elapsed| {
                pick.run(elapsed, || {
                    assert_eq!(*shared.vdd_output.lock(), None, "not attached yet");
                    crate::capture::click_vdd_resolution(&shared, size);
                })
            };
            let mut driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
            driver.settle_takes = secs(2.0);
            attach(&shared, &driver, ATTACH_TIMEOUT);
            assert!(pick.done.get());
            assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
            let queued = settle_queued(&shared);
            run(&shared, &driver, ATTACH_TIMEOUT, false);
            let wanted = driver.wanted.borrow().clone();
            (queued, driver.calls(), wanted)
        };
        // During the Enable: settled on it, nothing more.
        let (queued, calls, wanted) = run_attach(secs(1.0), (1510, 992));
        assert!(!queued);
        assert_eq!(calls, [Call::Prepare, Call::Enable, Call::Settle]);
        assert_eq!(wanted, [Some(mode(1510, 992))]);
        // While the mode was being set: a settle of its own after it.
        let (queued, calls, wanted) = run_attach(secs(4.5), (914, 600));
        assert!(queued);
        assert_eq!(
            calls,
            [Call::Prepare, Call::Enable, Call::Settle, Call::Settle]
        );
        assert_eq!(wanted, [Some(mode(2266, 1488)), Some(mode(914, 600))]);
    }

    /// PR #72's attach work, in the worker: the card is named just before
    /// the Enable, a display that attaches is brought to the iPad's mode,
    /// and one that never does is reported while it is still on.
    #[test]
    fn the_worker_names_the_card_before_the_enable_and_reports_a_timeout_while_on() {
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let on_sleep = |_| {};
        let driver = FakeDriver::new(secs(3.0), Some(secs(0.5)), &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(driver.calls(), [Call::Prepare, Call::Enable, Call::Settle]);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);

        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let driver = FakeDriver::new(secs(3.0), None, &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(
            driver.calls(),
            [
                Call::Prepare,
                Call::Enable,
                Call::Report(Failure::AttachTimeout),
                Call::Disable
            ]
        );
        assert_eq!(remembered_failure(&shared), Some("attach_timeout"));
    }

    /// The Enable task's report reaches the snapshot. A device it enabled
    /// that cannot show a display is turned back off, after the gap; a
    /// missing device or a task that could not say is left alone.
    #[test]
    fn a_failed_enable_is_reported_and_an_enabled_broken_device_turned_off() {
        use std::sync::Arc;
        struct Sink(Arc<parking_lot::Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let on_sleep = |_| {};
        for (report, turned_off, logged) in [
            (
                Ok(DeviceState::Problem(43)),
                true,
                "reason=\"task_failed\" device=problem_43",
            ),
            (
                Ok(DeviceState::NoDriver),
                true,
                "reason=\"task_failed\" device=no_driver",
            ),
            (
                Ok(DeviceState::Missing),
                false,
                "reason=\"task_failed\" device=missing",
            ),
            (
                Err("display tasks missing"),
                false,
                "reason=\"task_missing\" device=unknown",
            ),
            (
                Err("display task timed out"),
                false,
                "reason=\"timeout\" device=unknown",
            ),
        ] {
            let shared = second_screen_selected();
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
            let driver = FakeDriver {
                enable_fails: Some(report),
                ..FakeDriver::new(secs(3.0), None, &on_sleep)
            };
            let out = Arc::new(parking_lot::Mutex::new(Vec::<u8>::new()));
            let writer = Arc::clone(&out);
            let subscriber = tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || Sink(Arc::clone(&writer)))
                .finish();
            crate::logging::prepare_log_capture();
            tracing::subscriber::with_default(subscriber, || {
                attach(&shared, &driver, ATTACH_TIMEOUT)
            });
            let lines = String::from_utf8(out.lock().clone()).unwrap();
            let line = lines
                .lines()
                .find(|line| line.contains("could not be enabled"))
                .unwrap_or_else(|| panic!("{lines}"));
            assert!(line.contains(logged), "{line}");
            assert!(
                line.contains("second_screen_fallback=\"enable_failed\""),
                "{line}"
            );
            assert!(!line.contains('?'), "no guessing: {line}");
            let mut expected = vec![
                Call::Prepare,
                Call::Enable,
                Call::Report(Failure::Enable(report)),
            ];
            if turned_off {
                expected.push(Call::Disable);
                let toggles = driver.toggles.borrow().clone();
                assert!(toggles[0].0 - secs(3.0) >= MIN_TOGGLE_GAP, "{toggles:?}");
            }
            assert_eq!(driver.calls(), expected, "{report:?}");
            assert_eq!(*shared.vdd_status.lock(), VddStatus::TaskFailed);
            assert_eq!(remembered_failure(&shared), Some("enable_failed"));
        }
    }

    /// The hybrid laptop: the Enable left the virtual display as the only
    /// screen, and the display guard gave the panel back without it. The
    /// start falls back to the mirror at once, with its own reason, instead
    /// of waiting 30 s for a display that cannot attach; the failure is
    /// remembered as a timeout's, with the same notice and wait.
    #[test]
    fn a_display_windows_left_alone_falls_back_at_once() {
        use std::sync::Arc;
        struct Sink(Arc<parking_lot::Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let shared = second_screen_selected();
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let on_sleep = |_| {};
        // It would attach later, if it were waited for.
        let driver = FakeDriver {
            turned_on: TurnedOn::Alone,
            ..FakeDriver::new(secs(7.0), Some(secs(1.0)), &on_sleep)
        };
        let out = Arc::new(parking_lot::Mutex::new(Vec::<u8>::new()));
        let writer = Arc::clone(&out);
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || Sink(Arc::clone(&writer)))
            .finish();
        crate::logging::prepare_log_capture();
        tracing::subscriber::with_default(subscriber, || attach(&shared, &driver, ATTACH_TIMEOUT));
        let lines = String::from_utf8(out.lock().clone()).unwrap();
        assert!(
            lines.contains(
                "Windows put the desktop on the virtual display alone — capturing the primary \
                 display instead second_screen_fallback=\"vdd_only\""
            ),
            "{lines}"
        );
        assert!(!lines.contains("did not attach in time"), "{lines}");
        assert_eq!(
            driver.calls(),
            [
                Call::Prepare,
                Call::Enable,
                Call::Report(Failure::AttachTimeout),
                Call::Disable
            ]
        );
        // Turned off after the gap, not after the attach wait.
        let toggles = driver.toggles.borrow().clone();
        assert_eq!(toggles[1].0 - toggles[0].0, MIN_TOGGLE_GAP, "{toggles:?}");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        assert_eq!(shared.vdd_output.lock().as_deref(), None);
        assert_eq!(remembered_failure(&shared), Some("attach_timeout"));
        assert_eq!(next_step(&shared, driver.now()), Step::Nothing);
    }

    /// "Windows added the second screen but kept your desktop off it": the
    /// iPad keeps the mirror, so after Try again the start waits 30 s for
    /// the user to choose Extend, as long as the usual wait and never added
    /// to it. With a shorter wait set, any other failure waits that.
    #[test]
    fn after_kept_off_the_desktop_the_next_start_waits_for_extend() {
        let on_sleep = |_| {};
        assert_eq!(EXTEND_TIMEOUT, ATTACH_TIMEOUT);
        for (problem, timeout, waits) in [
            (
                Some(VddProblem::NotExtended),
                ATTACH_TIMEOUT,
                EXTEND_TIMEOUT,
            ),
            (Some(VddProblem::NotExtended), SHORT_TIMEOUT, EXTEND_TIMEOUT),
            (Some(VddProblem::NoDisplay), SHORT_TIMEOUT, SHORT_TIMEOUT),
            (None, SHORT_TIMEOUT, SHORT_TIMEOUT),
            (None, ATTACH_TIMEOUT, ATTACH_TIMEOUT),
        ] {
            let shared = second_screen_selected();
            *shared.vdd_problem.lock() = problem;
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
            let driver = FakeDriver::new(secs(3.0), None, &on_sleep);
            attach(&shared, &driver, timeout);
            let toggles = driver.toggles.borrow().clone();
            let waited = toggles[1].0 - toggles[0].0;
            assert!(
                waited >= waits && waited < waits + secs(1.0),
                "{problem:?}: {toggles:?}"
            );
            assert_eq!(*shared.vdd_problem.lock(), None, "cleared at each attempt");
        }
        // Extend chosen 20 s into the wait: the second screen appears.
        let shared = second_screen_selected();
        *shared.vdd_problem.lock() = Some(VddProblem::NotExtended);
        connect_viewer(&shared);
        assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
        let driver = FakeDriver::new(secs(3.0), Some(secs(20.0)), &on_sleep);
        attach(&shared, &driver, ATTACH_TIMEOUT);
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
    }

    /// A mode change that ends a start the display has kept waiting logs a
    /// snapshot, once per launch; a quick one does not.
    #[test]
    fn a_long_cancelled_start_is_reported_once() {
        let shared = second_screen_selected();
        let cancel_after = |at: f64| {
            // Each run has its own clock: forget the last run's toggle.
            *shared.second_screen.lock() = State::default();
            *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
            *shared.vdd_status.lock() = VddStatus::WaitingForClient;
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, Instant::now()), Step::Attach);
            let switch = Once::at(secs(at));
            let on_sleep = |elapsed: Duration| {
                switch.run(elapsed, || {
                    *shared.capture_target.lock() = CaptureTarget::PrimaryAuto
                })
            };
            let driver = FakeDriver::new(secs(3.0), None, &on_sleep);
            attach(&shared, &driver, ATTACH_TIMEOUT);
            driver.calls()
        };
        assert_eq!(
            cancel_after(3.5),
            [Call::Prepare, Call::Enable, Call::Disable]
        );
        let calls = cancel_after(6.0);
        assert!(
            matches!(calls[2], Call::Report(Failure::Cancelled(waited)) if waited >= secs(3.0)),
            "{calls:?}"
        );
        assert_eq!(calls[3], Call::Disable);
        assert_eq!(
            cancel_after(6.0),
            [Call::Prepare, Call::Enable, Call::Disable]
        );
    }

    #[test]
    fn a_late_enable_survives_a_gap_in_the_same_session() {
        use crate::transport::session::LIVENESS_TIMEOUT;
        // The monitor may appear while the iPad is silent or after it returns.
        for during_gap in [true, false] {
            let arrives = if during_gap { secs(18.0) } else { secs(23.0) };
            let shared = second_screen_selected();
            let screens = |at| {
                if at >= arrives {
                    extended(at)
                } else {
                    vec![output("panel", true)]
                }
            };
            let driver = FakeDriver {
                screens: Some(&screens),
                paths: Some(&|at| Some(paths(&screens(at)))),
                enable_fails: Some(Err("display task timed out")),
                ..FakeDriver::new(secs(16.0), None, &|_| {})
            };
            connect_and_attach(&shared, &driver);
            let id = shared.session.lock().session_id().unwrap();
            let hear = viewer_reports(&shared);
            hear(driver.now());
            driver.sleep(LIVENESS_TIMEOUT);
            shared.session.lock().tick(&HoldConfig, false, driver.now());
            assert!(shared.session.lock().on_hold());
            tick(&shared, &driver);
            assert!(shared.vdd_output.lock().is_none());
            driver.sleep(secs(2.6));
            hear(driver.now());
            assert!(shared.client_heard());
            assert_eq!(shared.session.lock().session_id(), Some(id));
            tick(&shared, &driver);
            assert_eq!(shared.vdd_output.lock().is_some(), during_gap);
            if !during_gap {
                driver.sleep(secs(1.4));
                tick(&shared, &driver);
            }
            assert_streams(&shared, &driver, "virtual");
            assert_eq!(
                driver
                    .calls()
                    .iter()
                    .filter(|&&c| c == Call::Enable)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn a_late_enable_only_moves_the_viewer_who_requested_it() {
        for report in [Err("display task timed out"), Err("display task queued")] {
            for end in [
                "watch",
                "task busy",
                "disconnect",
                "replace",
                "mirror",
                "stop",
                "expire",
            ] {
                let shared = second_screen_selected();
                let screens = |at| {
                    let mut out = vec![output("panel", true)];
                    if at >= secs(20.0) {
                        let mut dock = output("dock", false);
                        dock.left = 1920;
                        out.push(dock);
                    }
                    if at >= secs(65.0) {
                        out.push(output("virtual", false));
                    }
                    out
                };
                let driver = FakeDriver {
                    screens: Some(&screens),
                    paths: Some(&|at| Some(paths(&screens(at)))),
                    enable_fails: Some(report),
                    // The gate confirms exactly once, before or after the monitor appears.
                    confirm_at: Some(secs(if end == "task busy" { 71.0 } else { 61.0 })),
                    ..FakeDriver::new(secs(16.0), None, &|_| {})
                };
                connect_ipad(&shared, 88, (2420, 1668));
                shared.desk.ask(Side::Above);
                shared.desk.done(Some(88), Side::Above, &Ok(Vec::new()));
                note_connected(&shared, driver.now());
                assert_eq!(tick(&shared, &driver), Step::Attach);
                assert_eq!(*shared.vdd_status.lock(), VddStatus::TaskFailed);
                driver.sleep(secs(45.0));
                tick(&shared, &driver);
                assert!(shared.vdd_output.lock().is_none());
                match end {
                    "disconnect" => disconnect(&shared),
                    "replace" => {
                        disconnect(&shared);
                        connect_viewer(&shared);
                        note_connected(&shared, driver.now());
                    }
                    "mirror" => *shared.capture_target.lock() = CaptureTarget::PrimaryAuto,
                    "stop" => stream_stopped(&shared),
                    "expire" => driver.sleep(secs(130.0)),
                    _ => {}
                }
                driver.sleep(secs(5.0));
                tick(&shared, &driver);
                if end == "task busy" {
                    assert!(
                        shared.vdd_output.lock().is_none(),
                        "Enable is still running"
                    );
                    driver.sleep(secs(5.0));
                    tick(&shared, &driver);
                }
                if matches!(end, "watch" | "task busy") {
                    assert_streams(&shared, &driver, "virtual");
                    assert_eq!(reusable_output(&shared).as_deref(), Some("virtual"));
                    assert_eq!(
                        driver
                            .calls()
                            .iter()
                            .filter(|&&c| c == Call::Enable)
                            .count(),
                        1
                    );
                    assert!(!driver.calls().contains(&Call::Disable));
                    assert!(!driver.calls().contains(&Call::MoveTo(Side::Above)));
                    assert!(driver.rates_kept.borrow().is_empty());
                } else {
                    assert!(!driver.calls().contains(&Call::Settle), "{end}");
                    assert!(shared.vdd_output.lock().is_none(), "{end}");
                    if end == "expire" || end == "replace" {
                        retry(&shared);
                        disconnect(&shared);
                        tick(&shared, &driver);
                    }
                    if matches!(end, "disconnect" | "expire" | "replace") {
                        driver.sleep(RELEASE_GRACE);
                        tick(&shared, &driver);
                        assert!(!needs_release(&shared));
                    }
                }
            }
        }
    }

    fn enables(driver: &FakeDriver) -> usize {
        let calls = driver.calls();
        calls.iter().filter(|&&call| call == Call::Enable).count()
    }

    /// The PC was locked or asleep past the wait for a late Enable: the iPad
    /// stayed on the mirror after the user came back, until Try again.
    #[test]
    fn a_lock_that_outlasts_the_late_enable_wait_gets_one_new_start() {
        for report in [Err("display task timed out"), Err("display task queued")] {
            for end in [
                "locked",
                "slept",
                "back early",
                "new session",
                "no lock",
                "mirror",
                "stop",
            ] {
                let shared = second_screen_selected();
                let away = away(&shared);
                let on = Cell::new(false);
                let screens = |at| {
                    if on.get() {
                        extended(at)
                    } else {
                        vec![output("panel", true)]
                    }
                };
                let mut driver = FakeDriver {
                    screens: Some(&screens),
                    paths: Some(&|at| Some(paths(&screens(at)))),
                    enable_fails: Some(report),
                    ..FakeDriver::new(secs(17.0), None, &|_| {})
                };
                connect_and_attach(&shared, &driver);
                assert_eq!(*shared.vdd_status.lock(), VddStatus::TaskFailed);
                away.store(end != "no lock", Ordering::Relaxed);
                driver.sleep(secs(5.0));
                tick(&shared, &driver);
                match end {
                    "back early" => away.store(false, Ordering::Relaxed),
                    "new session" => {
                        disconnect(&shared);
                        tick(&shared, &driver);
                        connect_viewer(&shared);
                        note_connected(&shared, driver.now());
                    }
                    "mirror" => *shared.capture_target.lock() = CaptureTarget::PrimaryAuto,
                    "stop" => stream_stopped(&shared),
                    _ => {}
                }
                if end == "slept" {
                    // The clock counts the sleep, and nothing ran meanwhile.
                    driver.sleep(secs(3600.0));
                } else {
                    for _ in 0..200 {
                        driver.sleep(secs(1.0));
                        if end == "back early" && enables(&driver) > 1 {
                            break;
                        }
                        tick(&shared, &driver);
                        if end != "back early" {
                            assert_eq!(enables(&driver), 1, "{end}: tried while away");
                        }
                    }
                }
                if matches!(end, "locked" | "slept" | "new session") {
                    tick(&shared, &driver);
                    assert_eq!(enables(&driver), 1, "{end}: tried while away");
                    // It works now that the desktop is back.
                    driver.enable_fails = None;
                    on.set(true);
                }
                away.store(false, Ordering::Relaxed);
                driver.sleep(DESKTOP_CHECK);
                match end {
                    "locked" | "slept" | "new session" => {
                        assert_eq!(tick(&shared, &driver), Step::Attach, "{end}");
                        assert_streams(&shared, &driver, "virtual");
                        assert_eq!(enables(&driver), 2, "{end}");
                    }
                    // Its new start failed too, with the desktop there.
                    "back early" => {
                        for _ in 0..300 {
                            driver.sleep(secs(1.0));
                            tick(&shared, &driver);
                        }
                        assert_eq!(enables(&driver), 2);
                    }
                    _ => {
                        for _ in 0..30 {
                            driver.sleep(secs(1.0));
                            assert_eq!(tick(&shared, &driver), Step::Nothing, "{end}");
                        }
                        assert_eq!(enables(&driver), 1, "{end}");
                    }
                }
            }
        }
    }

    /// An Enable refused or failed while the PC was locked, as one still
    /// behind the last Disable is: tried again once, after the unlock.
    #[test]
    fn an_enable_that_fails_while_the_desktop_is_away_is_tried_again_once_it_is_back() {
        for (report, locked, tries) in [
            (Err("display task failed"), true, 2),
            (Err("display task not responding"), true, 2),
            (Err("display task failed"), false, 1),
            // An unlock doesn't repair these.
            (Err("display tasks missing"), true, 1),
            (Ok(DeviceState::Missing), true, 1),
            (Ok(DeviceState::Problem(43)), true, 1),
        ] {
            let shared = second_screen_selected();
            let away = away(&shared);
            away.store(locked, Ordering::Relaxed);
            let driver = FakeDriver {
                enable_fails: Some(report),
                ..FakeDriver::new(secs(2.0), None, &|_| {})
            };
            connect_and_attach(&shared, &driver);
            for _ in 0..60 {
                driver.sleep(secs(1.0));
                assert_eq!(tick(&shared, &driver), Step::Nothing, "{report:?}");
            }
            away.store(false, Ordering::Relaxed);
            for _ in 0..60 {
                driver.sleep(secs(1.0));
                tick(&shared, &driver);
            }
            assert_eq!(enables(&driver), tries, "{report:?} locked={locked}");
            assert_eq!(*shared.vdd_status.lock(), VddStatus::TaskFailed);
        }
    }

    #[test]
    fn a_viewer_leaving_a_failed_start_gets_only_one_automatic_disable() {
        let s = second_screen_selected();
        let d = FakeDriver {
            enable_fails: Some(Err("display task queued")),
            disable_failures: Cell::new(1),
            ..FakeDriver::new(secs(1.0), None, &|_| {})
        };
        connect_and_attach(&s, &d);
        disconnect(&s);
        tick(&s, &d);
        for _ in 0..32 {
            d.sleep(secs(60.0));
            tick(&s, &d);
        }
        assert_eq!(d.toggles.borrow().len(), 1);
        assert!(needs_release(&s));
        stream_stopped(&s);
        run(&s, &d, ATTACH_TIMEOUT, false);
        assert_eq!(d.toggles.borrow().len(), 2);
        assert!(!needs_release(&s));
    }

    /// A real screen before Enable, then no new capturable output until
    /// Windows separates the desktops.
    struct Startup<'a> {
        clock: FakeDriver<'a>,
        layout: &'a str,
        resolves: Option<Duration>,
        writes: RefCell<Vec<Duration>>,
    }

    impl Startup<'_> {
        fn fixed(&self) -> bool {
            self.resolves.is_some_and(|t| self.clock.elapsed.get() >= t)
                || (!self.layout.contains("declined") && !self.writes.borrow().is_empty())
        }
    }

    impl Driver for Startup<'_> {
        fn active_paths(&self) -> Option<Vec<crate::vdd_snapshot::ActivePath>> {
            if self.fixed()
                && (self.layout == "unidentified"
                    || self.layout == "renaming"
                        && self
                            .writes
                            .borrow()
                            .first()
                            .is_some_and(|at| self.clock.elapsed.get() < *at + secs(0.5)))
            {
                // The new name can become visible before DisplayConfig binds it.
                return None;
            }
            Some(paths(&self.outputs()))
        }
        fn outputs(&self) -> Vec<OutputInfo> {
            if self.layout == "lost after enable"
                && !self.fixed()
                && self.clock.elapsed.get() >= secs(3.)
            {
                return vec![output("virtual", true)];
            }
            if self.layout == "renaming"
                && self
                    .writes
                    .borrow()
                    .first()
                    .is_some_and(|at| self.clock.elapsed.get() < *at + secs(0.1))
            {
                return vec![output("panel", true), output("old", false)];
            }
            if self.layout == "dock wakes" && self.fixed() {
                let mut dock = output("dock", false);
                dock.left = 5000;
                vec![output("panel", true), dock, output("virtual", false)]
            } else if self.fixed() {
                extended(self.clock.elapsed.get())
            } else {
                vec![output("panel", true)]
            }
        }
        fn turned_on(&self) -> TurnedOn {
            match self.layout {
                "alone" | "alone declined" => TurnedOn::Alone,
                "panel lost" => TurnedOn::PanelLost,
                _ => TurnedOn::Beside,
            }
        }
        fn prepare(&self, _: &[OutputInfo]) {}
        fn set_enabled(&self, on: bool) -> bool {
            self.clock.set_enabled(on)
        }
        fn sleep(&self, d: Duration) {
            self.clock.sleep(d);
        }
        fn now(&self) -> Instant {
            self.clock.now()
        }
        fn monitors(&self) -> Option<Vec<Monitor>> {
            let pc = Monitor {
                id: "panel".into(),
                device: "panel".into(),
                ipad: false,
                size: (1920, 1080),
                hz: 120,
                place: (0, 0),
                saved: None,
            };
            let t = self.clock.elapsed.get();
            if t != Duration::ZERO && !self.layout.starts_with("alone") {
                assert!(
                    t >= self.clock.enable_takes + secs(10.0),
                    "layout read at {t:?}"
                );
            }
            if t < secs(3.0) {
                return Some(vec![pc]);
            }
            let mut vdd = Monitor {
                id: "MTT1337".into(),
                ipad: true,
                ..pc.clone()
            };
            if self.layout == "two sources" {
                vdd.device = "second".into();
            }
            let mut all = vec![pc.clone(), vdd];
            match self.layout {
                "primary" => all[0].place = (1920, 0),
                "alone" | "alone declined" | "panel lost" | "lost after enable" => {
                    all.remove(0);
                }
                "third" => all.push(pc),
                "changed during check" if t >= secs(12.0) => all[0].hz = 60,
                "moved" if t >= secs(4.0) => all[1].place = (1920, 0),
                "different" => all[0].id = "dock".into(),
                "rate" => all[0].hz = 60,
                "size" => all[0].size = (800, 600),
                "missing" => return None,
                _ => {}
            }
            Some(all)
        }
        fn extension(
            &self,
            _: &Monitor,
            current: &[Monitor],
            before: &BeforeEnable,
        ) -> Option<Extension<'_>> {
            if self.layout == "lost after enable" {
                assert!(matches!(current, [m] if m.ipad));
                let original = before.paths.as_deref().unwrap();
                assert!(matches!(original, [m] if !m.virtual_display && m.source == "PANEL"));
                assert!(matches!(self.active_paths().as_deref(), Some([m]) if m.virtual_display));
            }
            Some(Box::new(|selected| {
                assert!(selected());
                self.writes.borrow_mut().push(self.clock.elapsed.get());
                self.fixed().then_some(self.layout != "late readback")
            }))
        }
    }

    #[test]
    fn a_lost_panel_and_a_late_readback_keep_the_original_desktop_for_the_whole_attach() {
        for layout in ["lost after enable", "late readback"] {
            let shared = second_screen_selected();
            let driver = Startup {
                clock: FakeDriver::new(secs(1.), None, &|_| {}),
                layout,
                resolves: None,
                writes: RefCell::default(),
            };
            connect_viewer(&shared);
            assert_eq!(next_step(&shared, driver.now()), Step::Attach);
            attach(&shared, &driver, ATTACH_TIMEOUT);
            assert_eq!(driver.writes.borrow().len(), 1, "{layout}");
            assert_eq!(
                shared.vdd_output.lock().as_deref(),
                Some("virtual"),
                "{layout}"
            );
            assert!(shared.second_screen.lock().temporary_primary, "{layout}");
        }
    }

    #[test]
    fn only_a_stable_copy_in_the_first_start_can_be_extended() {
        for layout in [
            "one source",
            "two sources",
            "declined",
            "brief",
            "slow rename",
            "wakes near timeout",
            "restored during check",
            "dock wakes",
            "renaming",
            "unidentified",
            "changed during check",
            "third",
            "moved",
            "different",
            "rate",
            "size",
            "missing",
            "left",
            "lock",
            "stop",
            "previous",
        ] {
            let s = second_screen_selected();
            let cancel = Once::at(secs(4.0));
            let on_sleep = |t| {
                cancel.run(t, || match layout {
                    "left" => disconnect(&s),
                    "stop" => stream_stopped(&s),
                    "lock" => {
                        *s.capture_block.lock() =
                            Some(crate::capture::recovery::CaptureBlock::SecureDesktop)
                    }
                    _ => {}
                })
            };
            let d = Startup {
                clock: FakeDriver::new(secs(1.0), None, &on_sleep),
                layout,
                resolves: match layout {
                    "brief" => Some(secs(4.4)),
                    "slow rename" => Some(secs(6.0)),
                    "restored during check" | "dock wakes" => Some(secs(12.0)),
                    "wakes near timeout" => Some(ATTACH_TIMEOUT),
                    _ => None,
                },
                writes: RefCell::default(),
            };
            connect_viewer(&s);
            if layout == "previous" {
                note_attached(&s, "virtual".into());
                assert_eq!(next_step(&s, d.now()), Step::Switch);
                *s.vdd_status.lock() = VddStatus::WaitingForClient;
            }
            assert_eq!(next_step(&s, d.now()), Step::Attach);
            attach(&s, &d, ATTACH_TIMEOUT);
            if matches!(
                layout,
                "one source"
                    | "two sources"
                    | "brief"
                    | "slow rename"
                    | "wakes near timeout"
                    | "restored during check"
                    | "dock wakes"
                    | "renaming"
            ) {
                assert_eq!(next_step(&s, d.now()), Step::Switch, "{layout}");
                assert_eq!(s.vdd_output.lock().as_deref(), Some("virtual"), "{layout}");
            }
            if matches!(
                layout,
                "one source"
                    | "two sources"
                    | "declined"
                    | "wakes near timeout"
                    | "renaming"
                    | "unidentified"
            ) {
                assert_eq!(d.writes.borrow().len(), 1, "{layout}");
                assert!((secs(13.0)..secs(14.0))
                    .contains(&(d.writes.borrow()[0] - d.clock.enable_takes)));
            } else {
                assert!(d.writes.borrow().is_empty(), "{layout}");
            }
            if layout == "unidentified" {
                assert!(s.vdd_output.lock().is_none());
                assert!(d.clock.calls().contains(&Call::Disable));
            }
            if layout == "declined" {
                assert!(d.clock.elapsed.get() >= d.clock.enable_takes + ATTACH_TIMEOUT);
                retry(&s);
                assert_eq!(next_step(&s, d.now()), Step::Attach);
                attach(&s, &d, ATTACH_TIMEOUT);
                assert_eq!(d.writes.borrow().len(), 1);
            }
        }
    }

    #[test]
    fn only_a_virtual_primary_beside_the_pc_gets_another_extend() {
        for layout in ["primary", "alone", "alone declined", "panel lost"] {
            let s = second_screen_selected();
            let d = Startup {
                clock: FakeDriver::new(secs(3.0), None, &|_| {}),
                layout,
                resolves: None,
                writes: RefCell::default(),
            };
            connect_viewer(&s);
            assert_eq!(next_step(&s, d.now()), Step::Attach);
            attach(&s, &d, ATTACH_TIMEOUT);
            if layout == "panel lost" {
                assert!(d.writes.borrow().is_empty());
                assert!(!d.clock.calls().contains(&Call::Disable));
            } else if layout == "primary" {
                assert_eq!(d.writes.borrow().len(), 1, "{layout}");
                assert!((secs(13.0)..secs(14.0))
                    .contains(&(d.writes.borrow()[0] - d.clock.enable_takes)));
                assert_eq!(next_step(&s, d.now()), Step::Switch, "{layout}");
            } else {
                assert!(d.writes.borrow().is_empty());
                let toggles = d.clock.toggles.borrow();
                let [(on_at, true), (off_at, false)] = toggles[..] else {
                    panic!("{toggles:?}");
                };
                assert_eq!(off_at - on_at, MIN_TOGGLE_GAP);
            }
        }
    }
}
