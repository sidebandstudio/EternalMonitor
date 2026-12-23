//! Send pacing for large frames.
//!
//! A keyframe fragments into hundreds of datagrams; blasting them back-to-back
//! overflows WiFi access-point queues exactly on the frames that matter most.
//! The pacer spreads a frame's datagrams into batches with short gaps — under
//! a HARD wall-clock budget, so a stretched sleep (macOS timer coalescing,
//! Windows 15.6 ms granularity) can only ever degrade to "no pacing", never to
//! added latency.

use std::time::{Duration, Instant};

/// Wake the async sender from a dedicated deadline thread. Tokio's millisecond
/// timer wheel and OS timer coalescing can stretch a nominal 250 us pause past
/// the entire frame budget. Socket/control processing stays on the runtime;
/// only the short deadline wait runs here. One request can be queued.
pub struct PacingClock {
    tx: std::sync::mpsc::SyncSender<(Instant, tokio::sync::oneshot::Sender<()>)>,
}

impl PacingClock {
    pub fn new() -> std::io::Result<Self> {
        let (tx, rx) =
            std::sync::mpsc::sync_channel::<(Instant, tokio::sync::oneshot::Sender<()>)>(1);
        std::thread::Builder::new()
            .name("packet-pacing".into())
            .spawn(move || {
                let mut timer = crate::capture::timing::FrameTimer::new();
                while let Ok((deadline, done)) = rx.recv() {
                    timer.wait_until(deadline);
                    let _ = done.send(());
                }
            })?;
        Ok(Self { tx })
    }

    pub async fn wait(&self, duration: Duration) {
        self.until(Instant::now() + duration.min(MAX_SPREAD)).await;
    }

    /// Waits until `deadline`, or not at all if a wait is already queued.
    pub async fn until(&self, deadline: Instant) {
        #[cfg(feature = "test-hooks")]
        super::probe::waited(deadline);
        let (done, ready) = tokio::sync::oneshot::channel();
        if self.tx.try_send((deadline, done)).is_ok() {
            let _ = ready.await;
        }
    }
}

/// Wakes the transport at a deadline from a dedicated thread, as
/// `PacingClock` does, for a pointer position waiting for the next frame
/// budget (Tokio's timer can wake 15 ms late on Windows). The transport arms
/// it at the top of each loop and selects on `wait`; arming the same
/// deadline again sends nothing, and the thread serves deadlines in order,
/// so only ones that never move earlier are armed.
pub struct Deadline {
    tx: std::sync::mpsc::Sender<Instant>,
    due: std::sync::Arc<tokio::sync::Notify>,
    armed: Option<Instant>,
}

impl Deadline {
    pub fn new(name: &str) -> std::io::Result<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<Instant>();
        let due = std::sync::Arc::new(tokio::sync::Notify::new());
        let notify = std::sync::Arc::clone(&due);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let mut timer = crate::capture::timing::FrameTimer::new();
                while let Ok(deadline) = rx.recv() {
                    timer.wait_until(deadline);
                    notify.notify_one();
                }
            })?;
        Ok(Self {
            tx,
            due,
            armed: None,
        })
    }

    pub fn arm(&mut self, deadline: Option<Instant>) {
        if deadline == self.armed {
            return;
        }
        self.armed = deadline;
        if let Some(deadline) = deadline {
            let _ = self.tx.send(deadline);
        }
    }

    pub fn armed(&self) -> bool {
        self.armed.is_some()
    }

    pub async fn wait(&mut self) {
        self.due.notified().await;
        self.armed = None;
    }
}

/// Frames at or below this many fragments go out unpaced.
pub const PACE_THRESHOLD_FRAGS: usize = 16;
/// Datagrams per burst between gaps.
pub const BATCH_SIZE: usize = 32;
/// The whole frame must be on the wire within this budget, unless it is so
/// large that its gaps alone would take longer: see [`budget`].
pub const MAX_SPREAD: Duration = Duration::from_millis(3);
/// The budget of the largest frames, less than a frame period at 120 fps.
pub const MAX_LARGE_SPREAD: Duration = Duration::from_millis(8);
/// Nominal gap between batches (recomputed against the hard budget).
pub const BATCH_GAP: Duration = Duration::from_micros(250);

/// How long a frame of `frags` datagrams may take. Each batch gets its gap
/// and as much again to be sent in. Under one budget for every size, a frame
/// of 700 datagrams ran out of it a third of the way and the rest left in
/// one burst.
fn budget(frags: usize) -> Duration {
    let batches = u32::try_from(frags / BATCH_SIZE).unwrap_or(u32::MAX);
    (2 * BATCH_GAP)
        .saturating_mul(batches)
        .clamp(MAX_SPREAD, MAX_LARGE_SPREAD)
}

/// Tracks the pacing schedule for one frame's send loop.
pub struct FramePacer {
    started: Instant,
    total_frags: usize,
    sent: usize,
}

impl FramePacer {
    pub fn new(total_frags: usize, now: Instant) -> Self {
        Self {
            started: now,
            total_frags,
            sent: 0,
        }
    }

    /// Record one datagram sent; returns how long to pause before the next
    /// one (zero for most datagrams — only batch boundaries pause, and only
    /// while the budget allows).
    pub fn after_send(&mut self, now: Instant) -> Duration {
        self.sent += 1;
        if self.total_frags <= PACE_THRESHOLD_FRAGS || self.sent >= self.total_frags {
            return Duration::ZERO;
        }
        if !self.sent.is_multiple_of(BATCH_SIZE) {
            return Duration::ZERO;
        }
        // Hard budget: whatever the OS did to previous gaps, never let pacing
        // push the frame past its budget.
        let elapsed = now.duration_since(self.started);
        if elapsed + BATCH_GAP > budget(self.total_frags) {
            return Duration::ZERO;
        }
        BATCH_GAP
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn deadline_thread_wakes_the_runtime_and_releases_on_drop() {
        let clock = PacingClock::new().unwrap();
        let started = Instant::now();
        for _ in 0..20 {
            clock.wait(BATCH_GAP).await;
        }
        assert!(started.elapsed() >= BATCH_GAP * 20);
        assert!(started.elapsed() < Duration::from_secs(1));
        let (done, ready) = tokio::sync::oneshot::channel();
        clock
            .tx
            .try_send((Instant::now() + BATCH_GAP, done))
            .unwrap();
        drop(clock);
        ready.await.unwrap(); // dropping the clock never strands a pending wait
    }

    #[test]
    fn small_frames_are_never_paced() {
        let now = Instant::now();
        let mut pacer = FramePacer::new(PACE_THRESHOLD_FRAGS, now);
        for _ in 0..PACE_THRESHOLD_FRAGS {
            assert_eq!(pacer.after_send(now), Duration::ZERO);
        }
    }

    #[test]
    fn large_frames_pause_at_batch_boundaries() {
        let now = Instant::now();
        let mut pacer = FramePacer::new(100, now);
        let mut pauses = 0;
        for i in 1..=100 {
            let pause = pacer.after_send(now);
            if pause > Duration::ZERO {
                pauses += 1;
                assert!(
                    i % BATCH_SIZE == 0,
                    "pause must land on a batch boundary, got {i}"
                );
            }
        }
        // 100 frags -> boundaries at 32, 64, 96 (not after the last datagram).
        assert_eq!(pauses, 3);
    }

    #[test]
    fn budget_exhaustion_disables_further_gaps() {
        let start = Instant::now();
        let mut pacer = FramePacer::new(1000, start);
        // Pretend the first gap was stretched way past the budget.
        let late = start + Duration::from_millis(10);
        for i in 1..=BATCH_SIZE * 3 {
            let pause = pacer.after_send(late);
            assert_eq!(
                pause,
                Duration::ZERO,
                "no further pacing once the budget is spent (datagram {i})"
            );
        }
    }

    /// Sending a batch takes a while too: here as long as the gap after it.
    #[test]
    fn a_large_frame_is_spread_to_its_end() {
        let start = Instant::now();
        for (frags, longest) in [(170, 3), (400, 7), (687, 8)] {
            let mut pacer = FramePacer::new(frags, start);
            let (mut now, mut burst, mut largest) = (start, 0, 0);
            for _ in 0..frags {
                now += BATCH_GAP / BATCH_SIZE as u32;
                burst += 1;
                largest = largest.max(burst);
                let pause = pacer.after_send(now);
                if pause > Duration::ZERO {
                    burst = 0;
                }
                now += pause;
            }
            assert!(now - start <= Duration::from_millis(longest) + BATCH_GAP * 11);
            assert!(largest <= frags / 3, "{frags}: a burst of {largest}");
        }
    }

    #[test]
    fn never_pauses_after_the_final_datagram() {
        let now = Instant::now();
        let mut pacer = FramePacer::new(BATCH_SIZE, now);
        for i in 1..=BATCH_SIZE {
            let pause = pacer.after_send(now);
            if i == BATCH_SIZE {
                assert_eq!(pause, Duration::ZERO);
            }
        }
    }
}
