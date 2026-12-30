//! Adaptive bitrate controller: a pure rung-ladder policy evaluated on each
//! receiver report. The transport applies the returned target through the
//! encoder-reconfigure path; this module never touches sockets or encoders.

use std::time::{Duration, Instant};

use eternal_wire::v2::control::ReceiverReport;
use tracing::info;

/// Candidate bitrates, low to high. The active ladder is this intersected
/// with the user's ceiling (the GUI "Max bitrate" slider).
const LADDER_BPS: [u32; 11] = [
    4_000_000, 6_000_000, 8_000_000, 10_000_000, 12_000_000, 15_000_000, 20_000_000, 25_000_000,
    30_000_000, 40_000_000, 50_000_000,
];

const DOWN_COOLDOWN: Duration = Duration::from_secs(3);
const UP_COOLDOWN: Duration = Duration::from_secs(15);
/// The wait after any change before a step up, while the encoder takes a
/// new bitrate only by reopening (AMF, libx265): each step there costs a
/// stutter and an IDR. On a link just below the next rung, a step up is
/// undone by a step down within seconds, so a probe that fails reopens the
/// encoder twice. A probe undone within [`PROBE_HOLDS`] doubles the wait,
/// up to [`UP_COOLDOWN_MAX`]; one that holds that long resets it. With any
/// encoder a probe that ends in a queue that stays (see [`WAITS`]) does so.
const REOPEN_UP_COOLDOWN: Duration = Duration::from_secs(30);
const UP_COOLDOWN_MAX: Duration = Duration::from_secs(120);
/// A step up held this long, with no step down, worked.
const PROBE_HOLDS: Duration = Duration::from_secs(30);
/// This long continuously clean before stepping up.
const CLEAN_WINDOW: Duration = Duration::from_secs(15);
/// Freeze the controller when reports stop (liveness machinery owns that).
const REPORT_STALE_AFTER: Duration = Duration::from_secs(2);

/// Fragment-loss thresholds per report interval.
const LOSS_DOWN_ONE: f64 = 0.02;
const LOSS_DOWN_TWO: f64 = 0.10;
const LOSS_CLEAN: f64 = 0.005;
const JITTER_DOWN_US: u32 = 15_000;
/// Allow this much path variation above the sender peak in a clean report.
const JITTER_CLEAN_MARGIN_US: u32 = 5_000;
/// Real write waits must add up within one report to count as congestion.
const SOCKET_WAIT_MIN: Duration = Duration::from_millis(5);

/// Pictures that wait this long on their way in two reports in a row, longer
/// in the second: the network carries less than the PC sends. Wi-Fi that
/// rests for a moment, up to 70 ms every 10 s, stays below.
const WAITS_LONG: Duration = Duration::from_millis(100);
/// How much longer, as a share of the time between the two: so much less
/// arrives than is sent.
const WAITS_LONGER: f64 = 0.05;
/// How much of what arrives the PC sends then, so that the queue empties.
const EMPTIES_AT: f64 = 0.85;
/// Pictures that wait at least this long in every report for `WAITS_ON` are a
/// queue that stays (see [`Tried`]). On an iPad's Wi-Fi in order, 95 of 100
/// reports say 16 ms or less.
const WAITS: Duration = Duration::from_millis(50);
const WAITS_ON: Duration = Duration::from_secs(3);
/// While the PC sends less than this share of the bitrate, a desktop where
/// little moves, what arrives says nothing about how much would.
const SENDS_LITTLE: f64 = 0.5;
/// Wi-Fi that rests for a moment, and not a weak one (see [`Trouble`]).
const HICCUP: Duration = Duration::from_secs(3);
/// Pictures arrive in time for at least this long before the bitrate goes
/// back up at once after it.
const IN_TIME_AGAIN: Duration = Duration::from_secs(1);

/// Give frames in flight one more report interval to arrive.
const NO_PROGRESS_GRACE: Duration = Duration::from_millis(500);

/// Over USB: step down when the tunnel dropped frames in this many of the
/// last three reports.
const TUNNEL_WINDOW_MASK: u8 = 0b111;
const TUNNEL_DROPS_TO_STEP: u32 = 2;

/// Over WiFi, a report with no frames is a still screen's when the PC
/// sent at most this many since the previous report. The PC counts a
/// frame as it sends it and the iPad as it arrives, so one sent within a
/// round trip of the report shows up only in the next; a still screen
/// sends about one a second, so a lone frame on its way is that, not a
/// link losing frames.
const STILL_FRAMES_SENT: u32 = 1;

#[derive(Default)]
struct SendJitter {
    epoch: Option<u32>,
    seq: u32,
    previous_transit_us: Option<u64>,
    jitter_us: f64,
    peak_us: u32,
    frame_wait_us: u64,
    fragments_in_frame: u16,
    complete_since_report: u32,
    fragments_since_report: u32,
    socket_wait: Duration,
}

impl SendJitter {
    fn record(
        &mut self,
        epoch: u32,
        seq: u32,
        capture_us: u64,
        send_us: u64,
        count: u16,
        waited: Duration,
    ) {
        if self.epoch != Some(epoch) || seq < self.seq {
            *self = Self {
                epoch: Some(epoch),
                ..Self::default()
            };
        }
        if self.seq != seq {
            self.seq = seq;
            self.frame_wait_us = 0;
            self.fragments_in_frame = 0;
        }

        self.socket_wait += waited;
        self.frame_wait_us += waited.as_micros() as u64;
        let transit_us = send_us.saturating_sub(capture_us + self.frame_wait_us);
        if let Some(previous) = self.previous_transit_us.replace(transit_us) {
            let delta_us = transit_us.abs_diff(previous) as f64;
            self.jitter_us += (delta_us - self.jitter_us) / 16.0;
        }
        self.peak_us = self.peak_us.max(self.jitter_us as u32);

        self.fragments_since_report += 1;
        self.fragments_in_frame += 1;
        if self.fragments_in_frame == count {
            self.complete_since_report += 1;
        }
    }

    fn take_peak(&mut self) -> u32 {
        // The filter keeps its value at the start of the next interval.
        std::mem::replace(&mut self.peak_us, self.jitter_us as u32)
    }
}

/// Pictures waited long. While Wi-Fi rests hardly anything arrives, which
/// says nothing about what it carries after. So if that was only a hiccup,
/// and the pictures come in time for as long as they didn't, the bitrate goes
/// back to a step below the one from before. Only once in [`PROBE_HOLDS`]: a
/// network that keeps resting gets the usual way up.
#[derive(Debug, Clone, Copy)]
struct Trouble {
    since: Instant,
    until: Instant,
    /// The bitrate from before.
    from_bps: u32,
}

/// Pictures wait in every report.
#[derive(Debug, Clone, Copy)]
struct Queue {
    since: Instant,
    /// The shortest and the longest wait since then.
    shortest: Duration,
    longest: Duration,
}

/// The one step down for a [`Queue`] that stays. If the PC sent a little more
/// than the network carries, it empties within seconds and doesn't come back
/// before the next step up. If pictures wait as before instead, the queue is
/// not this stream's: the way itself takes that long, by turns, or another
/// device fills the access point. Then the step is given back, and only what
/// they wait beyond that counts.
#[derive(Debug, Clone, Copy)]
struct Tried {
    /// The shortest wait before it.
    shortest: Duration,
    from_bps: u32,
}

/// A report interval at whose end pictures waited long.
#[derive(Debug, Clone, Copy)]
struct Late {
    /// Fragments that arrived and that were sent.
    received: u32,
    sent: u32,
    took: Duration,
    waited: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbrDecision {
    pub target_bps: u32,
    pub changed: bool,
}

pub struct AbrController {
    enabled: bool,
    ceiling_bps: u32,
    current_bps: u32,
    last_change: Option<(Instant, bool)>, // (when, was_downgrade)
    clean_since: Option<Instant>,
    // Before the first change only. A busy, consistently clear LAN can try
    // one higher rung early, without relaxing normal recovery after loss.
    fast_since: Option<Instant>,
    last_report_at: Option<Instant>,
    prev_cumulative: Option<ReceiverReport>,
    send_jitter: SendJitter,
    no_progress_since: Option<Instant>,
    /// The USB tunnel's cumulative dropped frames at the previous report.
    prev_tunnel_drops: Option<u64>,
    /// Whether the tunnel dropped frames in each of the latest reports,
    /// newest in bit 0.
    tunnel_drop_history: u8,
    /// The encoder takes a new bitrate only by reopening (see
    /// [`Self::encoder_reopens`]).
    encoder_reopens: bool,
    /// How many probes in a row failed: each doubles the wait before the next
    /// (see [`REOPEN_UP_COOLDOWN`]).
    failed_probes: u32,
    /// The latest step up is a probe a step down undoes: no session on
    /// another link started since.
    probe_pending: bool,
    /// Whether the current session is over USB, once one started.
    session_usb: Option<bool>,
    /// The size of a full media datagram.
    datagram_bytes: u32,
    /// How long pictures wait on their way (see [`super::on_the_way`]).
    waiting: Duration,
    late: Option<Late>,
    queue: Option<Queue>,
    tried: Option<Tried>,
    /// How long pictures wait whatever the PC sends (see [`Tried`]).
    not_ours: Duration,
    /// When they last waited [`WAITS`] or longer.
    waited_at: Option<Instant>,
    trouble: Option<Trouble>,
    /// When the bitrate last went back at once.
    went_back: Option<Instant>,
}

impl AbrController {
    /// Starts at min(ceiling, 15 Mbps) per the plan.
    pub fn new(ceiling_bps: u32, enabled: bool) -> Self {
        let start = clamp_to_ladder(
            if enabled {
                ceiling_bps.min(15_000_000)
            } else {
                ceiling_bps
            },
            ceiling_bps,
        );
        Self {
            enabled,
            ceiling_bps,
            current_bps: start,
            last_change: None,
            clean_since: None,
            fast_since: None,
            last_report_at: None,
            prev_cumulative: None,
            send_jitter: SendJitter::default(),
            no_progress_since: None,
            prev_tunnel_drops: None,
            tunnel_drop_history: 0,
            encoder_reopens: false,
            failed_probes: 0,
            probe_pending: false,
            session_usb: None,
            datagram_bytes: 0,
            waiting: Duration::ZERO,
            late: None,
            queue: None,
            tried: None,
            not_ours: Duration::ZERO,
            waited_at: None,
            trouble: None,
            went_back: None,
        }
    }

    pub(super) fn with_stream_epoch(mut self, epoch: u32) -> Self {
        self.send_jitter.epoch = Some(epoch);
        self
    }

    /// Whether the open encoder session takes a new bitrate only by
    /// reopening it, as the transport reads it before each report. Then a
    /// step up waits [`REOPEN_UP_COOLDOWN`] or more after any change instead
    /// of [`UP_COOLDOWN`]. Steps down are not held: they relieve a link that
    /// is losing frames.
    pub fn encoder_reopens(&mut self, reopens: bool) {
        self.encoder_reopens = reopens;
    }

    /// Media goes out in datagrams of up to `bytes`.
    pub(super) fn datagrams_of(&mut self, bytes: u32) {
        self.datagram_bytes = bytes;
    }

    /// How long pictures wait on their way over Wi-Fi, by the report that
    /// [`Self::on_report`] takes next at `now`. Returns how much of it is
    /// this stream's own.
    pub(super) fn pictures_wait(&mut self, waiting: Duration, now: Instant) -> Duration {
        if waiting >= WAITS {
            self.waited_at = Some(now);
        } else if self
            .waited_at
            .is_none_or(|when| now.duration_since(when) >= PROBE_HOLDS)
        {
            self.not_ours = Duration::ZERO;
        }
        self.waiting = waiting.saturating_sub(self.not_ours);
        self.waiting
    }

    /// Whether to take the one step down for a queue that stays, or the
    /// bitrate from before it, if it changed nothing.
    fn queue_stays(&mut self, now: Instant) -> (bool, Option<u32>) {
        let waiting = self.waiting;
        let queue = self.queue.get_or_insert(Queue {
            since: now,
            shortest: waiting,
            longest: waiting,
        });
        queue.shortest = queue.shortest.min(waiting);
        queue.longest = queue.longest.max(waiting);
        if now.duration_since(queue.since) < WAITS_ON {
            return (false, None);
        }
        let Some(tried) = &mut self.tried else {
            return (true, None);
        };
        let queue = *queue;
        self.queue = None;
        if queue.shortest.abs_diff(tried.shortest) >= WAITS {
            // It empties, or it still grows.
            tried.shortest = queue.shortest;
            return (false, None);
        }
        self.not_ours += queue.longest;
        self.failed_probes = 0;
        let back = clamp_to_ladder(tried.from_bps, self.ceiling_bps);
        self.tried = None;
        (false, Some(back))
    }

    /// The bitrate that fits through a network where pictures wait longer
    /// and longer, or wait long and get lost: just below what arrived since
    /// the report before the last, so that they catch up. A step down for
    /// lost fragments comes a queue too late: the pictures of a second or two
    /// are waiting by then.
    fn fits(&mut self, received: u32, sent: u32, took: Duration, lossy: bool) -> Option<u32> {
        if self.waiting < WAITS_LONG || received == 0 {
            self.late = None;
            return None;
        }
        let late = Late {
            received,
            sent,
            took,
            waited: self.waiting,
        };
        let before = self.late.replace(late)?;
        let longer = self.waiting.saturating_sub(before.waited);
        if longer < took.mul_f64(WAITS_LONGER) && !lossy {
            return None;
        }
        let per_second = |fragments: u32| {
            let bits = f64::from(fragments) * f64::from(self.datagram_bytes) * 8.0;
            bits / (before.took + took).as_secs_f64()
        };
        if per_second(before.sent + sent) < SENDS_LITTLE * f64::from(self.current_bps) {
            return Some(step(self.current_bps, -1, self.ceiling_bps));
        }
        let arrives = per_second(before.received + received);
        Some(clamp_to_ladder(
            (arrives * EMPTIES_AT) as u32,
            self.ceiling_bps,
        ))
    }

    /// Pictures wait long, at `now`.
    fn note_trouble(&mut self, now: Instant) {
        match &mut self.trouble {
            Some(trouble) if now < trouble.until + DOWN_COOLDOWN => trouble.until = now,
            trouble => {
                *trouble = Some(Trouble {
                    since: now,
                    until: now,
                    from_bps: self.current_bps,
                });
            }
        }
    }

    /// The bitrate to go back to at once at `now`, with everything in order
    /// since `clean_since`, about when the trouble ended.
    fn after_hiccup(&self, clean_since: Instant, now: Instant) -> Option<u32> {
        let trouble = self.trouble?;
        let lasted = trouble.until - trouble.since;
        let back = step(trouble.from_bps, -1, self.ceiling_bps);
        let went_back = self
            .went_back
            .is_some_and(|when| now.duration_since(when) < PROBE_HOLDS);
        (lasted <= HICCUP
            && clean_since < trouble.until + DOWN_COOLDOWN
            && now >= clean_since + lasted.max(IN_TIME_AGAIN)
            && back > self.current_bps
            && !went_back)
            .then_some(back)
    }

    /// The wait after a change before a step up.
    fn up_cooldown(&self) -> Duration {
        let shortest = if self.encoder_reopens {
            REOPEN_UP_COOLDOWN
        } else {
            UP_COOLDOWN
        };
        (shortest * 2u32.pow(self.failed_probes)).min(UP_COOLDOWN_MAX)
    }

    /// A step down at `now`, for a queue that `stays` or another reason. One
    /// soon after a step up undoes that probe: the next waits twice as long,
    /// if the encoder reopens or the queue stays.
    fn note_down(&mut self, now: Instant, stays: bool) {
        let undoes_probe = self.probe_pending
            && matches!(
                self.last_change,
                Some((when, false)) if now.duration_since(when) < PROBE_HOLDS
            );
        if undoes_probe && (self.encoder_reopens || stays) {
            self.failed_probes = (self.failed_probes + 1).min(3);
        }
        self.last_change = Some((now, true));
        self.queue = None;
        self.tried = None;
    }

    /// A step up that has held for [`PROBE_HOLDS`] worked: the next waits
    /// the shortest time again.
    fn note_probe_held(&mut self, now: Instant) {
        if matches!(
            self.last_change,
            Some((when, false)) if now.duration_since(when) >= PROBE_HOLDS
        ) {
            self.failed_probes = 0;
        }
    }

    pub fn current_bps(&self) -> u32 {
        self.current_bps
    }

    /// Feed each original video datagram as it leaves WiFi pacing. The
    /// iPad uses the same RFC 3550 filter and skips repairs. Remove socket
    /// waits from this fragment and the remaining fragments of its burst.
    pub(crate) fn note_udp_fragment_sent(
        &mut self,
        epoch: u32,
        seq: u32,
        capture_us: u64,
        send_us: u64,
        frag_count: u16,
        waited: Duration,
    ) {
        if self.enabled {
            self.send_jitter
                .record(epoch, seq, capture_us, send_us, frag_count, waited);
        }
    }

    pub(super) fn note_socket_wait(&mut self, waited: Duration) {
        self.send_jitter.socket_wait += waited;
    }

    /// The user moved the ceiling: re-clamp immediately.
    pub fn set_ceiling(&mut self, ceiling_bps: u32) -> AbrDecision {
        self.ceiling_bps = ceiling_bps;
        let clamped = clamp_to_ladder(
            if self.enabled {
                self.current_bps
            } else {
                ceiling_bps
            },
            ceiling_bps,
        );
        let changed = clamped != self.current_bps;
        self.current_bps = clamped;
        AbrDecision {
            target_bps: self.current_bps,
            changed,
        }
    }

    /// Evaluate one receiver report (cumulative counters — this diffs them).
    /// `tunnel_drops` is the USB tunnel's cumulative count of frames dropped
    /// because it fell behind, or `None` on WiFi.
    ///
    /// The cable loses nothing, so over USB the iPad's loss, repair and
    /// partial-frame figures say nothing about the link: a partial frame is
    /// one still arriving. 0.3.1 read them as network loss and cut a slow
    /// PC's bitrate two rungs at once. Over USB only a queue that dropped
    /// frames in at least two of the last three reports steps down, and one
    /// rung at a time. A single burst does not; a link that drops every
    /// other report does. Jitter does not either: the iPad measures it from
    /// the capture time, so over the cable it is the PC's encode time
    /// varying, which a lower bitrate does not fix.
    ///
    /// On WiFi, more than 15 ms of jitter beyond the sender peak is enough
    /// to step down. The sender peak is per report interval, not per packet.
    /// Reordering inflates reported jitter. Network jitter that coincides
    /// with sender jitter needs corroboration from loss, repairs or socket
    /// waits in the interval. A high report can count as clean if it is
    /// within 5 ms of the sender peak and there is no corroboration.
    ///
    /// `frames_sent` is the video send attempts since the previous report
    /// accepted by ABR. A report with no frames neither starts nor breaks the clean
    /// streak when the PC sent next to none either (a still screen sends
    /// about one a second, [`STILL_FRAMES_SENT`]). Over WiFi, when it sent
    /// more, they were lost, all of each frame, which the iPad does not
    /// count: the streak starts again. Over USB a frame is lost only where
    /// the tunnel drops it, so a report without frames is neutral unless the
    /// tunnel dropped some: a slow encode followed by a fast one can leave
    /// two frames queued behind a stalled writer when the iPad reports.
    pub fn on_report(
        &mut self,
        report: &ReceiverReport,
        tunnel_drops: Option<u64>,
        frames_sent: u32,
        now: Instant,
    ) -> AbrDecision {
        let unchanged = AbrDecision {
            target_bps: self.current_bps,
            changed: false,
        };
        if !self.enabled {
            return unchanged;
        }

        let wifi = tunnel_drops.is_none();
        // A report from another epoch cannot close this sender interval.
        if wifi
            && self
                .send_jitter
                .epoch
                .is_some_and(|epoch| report.stream_epoch != epoch)
        {
            return unchanged;
        }
        self.note_probe_held(now);
        // An early return (including an idle interval) breaks the fast run.
        let fast_since = self.fast_since.take();

        // The iPad resets its counters on an epoch change or sequence wrap.
        let prev = self.prev_cumulative.filter(|prev| {
            prev.stream_epoch == report.stream_epoch
                && !(wifi && prev.highest_seq.saturating_sub(report.highest_seq) > u32::MAX / 2)
        });
        if prev.is_none() {
            self.clean_since = None;
        }
        let previous = prev.unwrap_or_default();
        let delta_received = report
            .frags_received
            .saturating_sub(previous.frags_received);
        let delta_lost = report.frags_lost.saturating_sub(previous.frags_lost);
        let delta_repaired = report
            .frags_repaired
            .saturating_sub(previous.frags_repaired);
        self.prev_cumulative = Some(*report);

        let stale = self
            .last_report_at
            .is_none_or(|last| now.duration_since(last) > REPORT_STALE_AFTER);
        if stale {
            self.clean_since = None;
        }
        let since_report = self
            .last_report_at
            .replace(now)
            .map_or(Duration::ZERO, |last| now.duration_since(last));

        let send_jitter_us = self.send_jitter.take_peak();
        let sent = std::mem::take(&mut self.send_jitter.complete_since_report);
        let sent_fragments = std::mem::take(&mut self.send_jitter.fragments_since_report);
        let socket_waited =
            std::mem::take(&mut self.send_jitter.socket_wait) >= SOCKET_WAIT_MIN && wifi;
        let stalled = wifi
            && !stale
            && prev.is_some()
            && report.highest_seq == previous.highest_seq
            && delta_received == 0
            && sent > STILL_FRAMES_SENT;
        let blackout = if stalled {
            now.duration_since(*self.no_progress_since.get_or_insert(now)) >= NO_PROGRESS_GRACE
        } else {
            self.no_progress_since = None;
            false
        };

        let total = u64::from(delta_received) + u64::from(delta_lost) + u64::from(delta_repaired);
        let (loss, repairs, congested_queue, tunnel_lossy) = match tunnel_drops {
            Some(drops) => {
                let dropped = self.prev_tunnel_drops.is_some_and(|prev| drops > prev);
                self.prev_tunnel_drops = Some(drops);
                self.tunnel_drop_history =
                    (self.tunnel_drop_history << 1 | u8::from(dropped)) & TUNNEL_WINDOW_MASK;
                let sustained = self.tunnel_drop_history.count_ones() >= TUNNEL_DROPS_TO_STEP;
                (0.0, 0.0, sustained, dropped)
            }
            None => {
                self.prev_tunnel_drops = None;
                self.tunnel_drop_history = 0;
                let loss = if total == 0 {
                    0.0
                } else {
                    f64::from(delta_lost) / total as f64
                };
                let repairs = f64::from(delta_repaired) / f64::from(delta_received.max(1));
                (loss, repairs, report.assembler_depth >= 3, false)
            }
        };

        let corroborated = loss >= LOSS_CLEAN || repairs >= LOSS_CLEAN || socket_waited;
        // Without new originals, the report repeats the iPad's old jitter.
        let jitter_reported = wifi && delta_received > 0 && report.jitter_us > JITTER_DOWN_US;
        let excess_us = report.jitter_us.saturating_sub(send_jitter_us);
        let jitter_high = jitter_reported && (excess_us > JITTER_DOWN_US || corroborated);
        let jitter_unexplained = jitter_reported && excess_us > JITTER_CLEAN_MARGIN_US;

        if wifi && self.waiting >= WAITS_LONG {
            self.note_trouble(now);
        }
        // One that loses fragments is full: that has its own steps below.
        let queues = !stale && wifi && self.waiting >= WAITS && loss <= LOSS_DOWN_ONE;
        if !queues {
            self.queue = None;
        }

        // ---- Straight to what fits, without a cooldown ----
        let fits = if wifi && !stale && prev.is_some() {
            self.fits(
                delta_received,
                sent_fragments,
                since_report,
                loss > LOSS_DOWN_ONE,
            )
        } else {
            self.late = None;
            None
        };
        if let Some(target) = fits.filter(|&fits| fits < self.current_bps) {
            info!(
                from = self.current_bps,
                to = target,
                waiting_ms = self.waiting.as_millis() as u64,
                loss_pct = format!("{:.1}", loss * 100.0),
                "ABR stepping bitrate down to what arrives"
            );
            self.clean_since = None;
            self.current_bps = target;
            self.note_down(now, false);
            return AbrDecision {
                target_bps: target,
                changed: true,
            };
        }

        let (stays, back) = if queues {
            self.queue_stays(now)
        } else {
            (false, None)
        };
        if let Some(target) = back.filter(|&back| back > self.current_bps) {
            info!(
                from = self.current_bps,
                to = target,
                not_ours_ms = self.not_ours.as_millis() as u64,
                "ABR stepping bitrate back up: pictures wait as before"
            );
            self.current_bps = target;
            self.last_change = Some((now, false));
            self.probe_pending = false;
            return AbrDecision {
                target_bps: target,
                changed: true,
            };
        }

        // ---- Downgrade path ----
        let down_rungs = if loss > LOSS_DOWN_TWO {
            2
        } else if loss > LOSS_DOWN_ONE
            || repairs > 0.05
            || congested_queue
            || jitter_high
            || blackout
            || stays
        {
            1
        } else {
            0
        };
        if down_rungs > 0 {
            self.clean_since = None;
            let in_cooldown = matches!(
                self.last_change,
                Some((when, true)) if now.duration_since(when) < DOWN_COOLDOWN
            );
            if !in_cooldown {
                let target = step(self.current_bps, -(down_rungs), self.ceiling_bps);
                // At the lowest bitrate too: there may be nothing to give back,
                // but what pictures wait may still be normal.
                let tried = self.queue.filter(|_| stays).map(|queue| Tried {
                    shortest: queue.shortest,
                    from_bps: self.current_bps,
                });
                if target != self.current_bps {
                    info!(
                        from = self.current_bps,
                        to = target,
                        waiting_ms = self.waiting.as_millis() as u64,
                        loss_pct = format!("{:.1}", loss * 100.0),
                        repair_pct = format!("{:.1}", repairs * 100.0),
                        jitter_us = report.jitter_us,
                        send_jitter_us,
                        socket_waited,
                        blackout,
                        "ABR stepping bitrate down"
                    );
                    self.current_bps = target;
                    self.note_down(now, stays);
                    self.tried = tried;
                    return AbrDecision {
                        target_bps: target,
                        changed: true,
                    };
                }
                if stays {
                    self.queue = None;
                    self.tried = tried;
                }
            }
            return unchanged;
        }

        // ---- Upgrade path ----
        let none_lost = match tunnel_drops {
            Some(_) => !tunnel_lossy,
            None => frames_sent <= STILL_FRAMES_SENT,
        };
        if total == 0 && none_lost && !stalled {
            return unchanged;
        }
        if total > 0
            && loss < LOSS_CLEAN
            && repairs < LOSS_CLEAN
            && !congested_queue
            && !tunnel_lossy
            && !jitter_unexplained
            && !socket_waited
            && !stalled
            && !(wifi && self.waiting >= WAITS_LONG)
        {
            let clean_since = *self.clean_since.get_or_insert(now);
            let up_cooldown_over = match self.last_change {
                Some((when, _)) => now.duration_since(when) >= self.up_cooldown(),
                None => true,
            };
            if wifi
                && self.last_change.is_none()
                && !self.encoder_reopens
                && !stale
                && prev.is_some()
                && (1..=120).contains(&report.rtt_ms_x10)
                && report.jitter_us <= JITTER_CLEAN_MARGIN_US
                && report.assembler_depth <= 1
                && report.decode_depth <= 1
                && self.waiting < WAITS
                && frames_sent >= 6
                && delta_received >= 64
                && delta_lost == 0
                && delta_repaired == 0
            {
                self.fast_since = Some(fast_since.unwrap_or(now));
            }
            let clean = now.duration_since(clean_since) >= CLEAN_WINDOW
                || self
                    .fast_since
                    .is_some_and(|start| now.duration_since(start) >= Duration::from_secs(6));
            let next =
                (clean && up_cooldown_over).then(|| step(self.current_bps, 1, self.ceiling_bps));
            let back = self.after_hiccup(clean_since, now);
            if let Some(target) = back.or(next) {
                if target != self.current_bps {
                    info!(
                        from = self.current_bps,
                        to = target,
                        "ABR stepping bitrate up"
                    );
                    self.current_bps = target;
                    self.last_change = Some((now, false));
                    self.tried = None;
                    self.probe_pending = true;
                    self.clean_since = Some(now);
                    if back.is_some() {
                        self.went_back = Some(now);
                    }
                    return AbrDecision {
                        target_bps: target,
                        changed: true,
                    };
                }
            }
        } else {
            self.clean_since = None;
        }

        unchanged
    }

    /// A new client session started. Its reports count from its own start,
    /// and the old session's clean streak and tunnel drops say nothing about
    /// it: they start again, as at a new stream epoch. `tunnel_drops` is the
    /// USB tunnel's cumulative drops as it starts, or `None` on WiFi: its
    /// first report counts the drops since then, not since that report.
    ///
    /// The bitrate and the wait after the last change stay. On another link
    /// than the last session's, the probe backoff starts again too: what
    /// failed on WiFi says nothing about the cable, and a step down there
    /// does not undo a probe made on WiFi. On the same link it stays, or a
    /// link that keeps reconnecting would probe every 30 s again.
    pub fn new_session(&mut self, tunnel_drops: Option<u64>) {
        self.prev_cumulative = None;
        self.send_jitter = SendJitter {
            epoch: self.send_jitter.epoch,
            ..SendJitter::default()
        };
        self.no_progress_since = None;
        self.waiting = Duration::ZERO;
        self.late = None;
        self.queue = None;
        self.tried = None;
        self.not_ours = Duration::ZERO;
        self.waited_at = None;
        self.trouble = None;
        self.went_back = None;
        self.clean_since = None;
        self.fast_since = None;
        self.prev_tunnel_drops = tunnel_drops;
        self.tunnel_drop_history = 0;
        let usb = tunnel_drops.is_some();
        if self.session_usb.replace(usb).is_some_and(|was| was != usb) {
            self.failed_probes = 0;
            self.probe_pending = false;
        }
    }

    /// The system had no buffer space for a datagram: one rung down at
    /// once, without waiting for the iPad to report the loss. Like any
    /// downgrade it waits out the cooldown after the last one, and starts
    /// it, so refusals and loss reports together step at most once per
    /// [`DOWN_COOLDOWN`].
    pub fn on_send_refused(&mut self, now: Instant) -> AbrDecision {
        let unchanged = AbrDecision {
            target_bps: self.current_bps,
            changed: false,
        };
        if !self.enabled {
            return unchanged;
        }
        self.clean_since = None;
        self.fast_since = None;
        if matches!(
            self.last_change,
            Some((when, true)) if now.duration_since(when) < DOWN_COOLDOWN
        ) {
            return unchanged;
        }
        let target = step(self.current_bps, -1, self.ceiling_bps);
        if target == self.current_bps {
            return unchanged;
        }
        info!(
            from = self.current_bps,
            to = target,
            reason = "no_buffer_space",
            "ABR stepping bitrate down"
        );
        self.current_bps = target;
        self.note_down(now, false);
        AbrDecision {
            target_bps: target,
            changed: true,
        }
    }
}

/// Nearest ladder rung at or below `bps`, capped by `ceiling`.
fn clamp_to_ladder(bps: u32, ceiling: u32) -> u32 {
    let cap = bps.min(ceiling);
    LADDER_BPS
        .iter()
        .rev()
        .copied()
        .find(|&rung| rung <= cap)
        .unwrap_or(LADDER_BPS[0])
}

/// Move `rungs` steps up (+) or down (−) the ladder from `from`, capped.
fn step(from: u32, rungs: i32, ceiling: u32) -> u32 {
    let current_index = LADDER_BPS
        .iter()
        .position(|&rung| rung >= from)
        .unwrap_or(LADDER_BPS.len() - 1);
    let target_index =
        (current_index as i32 + rungs).clamp(0, LADDER_BPS.len() as i32 - 1) as usize;
    LADDER_BPS[target_index].min(clamp_to_ladder(u32::MAX, ceiling))
}

#[cfg(test)]
mod tests {
    use super::*;
    use eternal_wire::reassembly::Reassembler;
    use eternal_wire::v2::media::MediaHeader;

    /// Frames the PC sent between two reports: a moving picture's, more
    /// than a still screen's.
    const SENT: u32 = 30;

    fn report(received: u32, lost: u32, depth: u8) -> ReceiverReport {
        ReceiverReport {
            frags_received: received,
            frags_lost: lost,
            assembler_depth: depth,
            ..Default::default()
        }
    }

    #[test]
    fn clear_busy_lan_can_try_just_one_early_rung() {
        for case in 0..10 {
            let mut abr = AbrController::new(30_000_000, true);
            abr.encoder_reopens(case == 1);
            let start = Instant::now();
            for i in 0..=26 {
                let mut sample = report(500 * (i + 1), 0, 0);
                sample.rtt_ms_x10 = match case {
                    2 => 0,
                    3 => 121,
                    _ => 45,
                };
                if case == 4 {
                    sample.jitter_us = 5_001;
                }
                if case == 5 {
                    sample.decode_depth = 2;
                }
                if case == 6 && i % 8 == 0 {
                    abr.new_session(None);
                }
                if case == 7 {
                    sample.frags_repaired = i / 5;
                }
                let sent = if case == 8 { 1 } else { SENT };
                let result = abr.on_report(
                    &sample,
                    (case == 9).then_some(0),
                    sent,
                    start + Duration::from_millis(500 * u64::from(i)),
                );
                assert_eq!(
                    result.changed,
                    case == 0 && i == 13,
                    "case {case}, sample {i}"
                );
            }
            assert_eq!(
                abr.current_bps(),
                if case == 0 { 20_000_000 } else { 15_000_000 }
            );
        }
    }

    #[test]
    fn starts_at_min_of_ceiling_and_fifteen() {
        assert_eq!(
            AbrController::new(20_000_000, true).current_bps(),
            15_000_000
        );
        assert_eq!(AbrController::new(8_000_000, true).current_bps(), 8_000_000);
        assert_eq!(AbrController::new(5_000_000, true).current_bps(), 4_000_000);
    }

    #[test]
    fn heavy_loss_steps_down_two_rungs_with_cooldown() {
        let mut abr = AbrController::new(20_000_000, true);
        let t0 = Instant::now();
        // 15% loss -> two rungs: 15M -> 10M.
        let d = abr.on_report(&report(850, 150, 0), None, SENT, t0);
        assert!(d.changed);
        assert_eq!(d.target_bps, 10_000_000);

        // Still lossy 1s later: inside the 3s down-cooldown, no change.
        let d = abr.on_report(
            &report(1700, 300, 0),
            None,
            SENT,
            t0 + Duration::from_secs(1),
        );
        assert!(!d.changed);

        // After the cooldown, mild loss steps one more rung: 10M -> 8M.
        let d = abr.on_report(
            &report(2540, 340, 0),
            None,
            SENT,
            t0 + Duration::from_secs(4),
        );
        assert!(d.changed);
        assert_eq!(d.target_bps, 8_000_000);
    }

    #[test]
    fn queue_depth_alone_steps_down() {
        let mut abr = AbrController::new(20_000_000, true);
        let d = abr.on_report(&report(1000, 0, 4), None, SENT, Instant::now());
        assert!(d.changed);
        assert_eq!(d.target_bps, 12_000_000);
    }

    #[test]
    fn clean_window_steps_up_after_cooldowns() {
        let mut abr = AbrController::new(20_000_000, true);
        let t0 = Instant::now();
        // Step down first: 15M -> 12M.
        let d = abr.on_report(&report(950, 50, 0), None, SENT, t0);
        assert_eq!(d.target_bps, 12_000_000);

        // Clean reports every 500ms; must NOT step up before 15s clean.
        let mut cumulative = 1000;
        let mut last = AbrDecision {
            target_bps: 12_000_000,
            changed: false,
        };
        for i in 1..=40 {
            cumulative += 500;
            let at = t0 + Duration::from_millis(500 * i);
            last = abr.on_report(&report(cumulative, 50, 0), None, SENT, at);
            if last.changed {
                assert!(
                    at.duration_since(t0) >= Duration::from_secs(15),
                    "stepped up too early at {:?}",
                    at.duration_since(t0)
                );
                break;
            }
        }
        assert!(last.changed, "a sustained clean window must step up");
        assert_eq!(last.target_bps, 15_000_000);
    }

    #[test]
    fn report_gap_resets_clean_streak() {
        let mut abr = AbrController::new(20_000_000, true);
        let t0 = Instant::now();
        abr.on_report(&report(950, 50, 0), None, SENT, t0); // down to 12M
                                                            // 10s of clean...
        let mut cumulative = 1000;
        for i in 1..=20 {
            cumulative += 500;
            abr.on_report(
                &report(cumulative, 50, 0),
                None,
                SENT,
                t0 + Duration::from_millis(500 * i),
            );
        }
        // ...then a 3s report outage, then clean again: the streak restarts,
        // so no upgrade until ~15s after the outage.
        let resume = t0 + Duration::from_secs(13);
        for i in 0..=8 {
            cumulative += 500;
            let d = abr.on_report(
                &report(cumulative, 50, 0),
                None,
                SENT,
                resume + Duration::from_secs(i),
            );
            assert!(!d.changed, "must not upgrade at +{i}s after an outage");
        }
    }

    #[test]
    fn repeated_stale_report_gaps_never_earn_clean_time() {
        let mut abr = AbrController::new(20_000_000, true);
        let t0 = Instant::now();
        for tick in 0..=10 {
            let at = t0 + Duration::from_secs(u64::from(tick) * 5);
            let r = report(500 * (tick + 1), 0, 0);
            assert!(!abr.on_report(&r, None, SENT, at).changed);
        }
    }

    #[test]
    fn ceiling_clamps_immediately_and_disabled_never_changes() {
        let mut abr = AbrController::new(20_000_000, true);
        let d = abr.set_ceiling(9_000_000);
        assert!(d.changed);
        assert_eq!(d.target_bps, 8_000_000);

        let mut off = AbrController::new(20_000_000, false);
        let d = off.on_report(&report(500, 500, 5), None, SENT, Instant::now());
        assert!(!d.changed, "disabled controller must never adapt");
    }

    #[test]
    fn floor_is_four_megabits() {
        let mut abr = AbrController::new(20_000_000, true);
        let mut now = Instant::now();
        let mut cumulative = (0u32, 0u32);
        for _ in 0..12 {
            cumulative = (cumulative.0 + 800, cumulative.1 + 200);
            abr.on_report(&report(cumulative.0, cumulative.1, 0), None, SENT, now);
            now += Duration::from_secs(4);
        }
        assert_eq!(abr.current_bps(), 4_000_000, "must bottom out at the floor");
    }

    #[test]
    fn repairs_step_down_before_unrecovered_loss() {
        let now = Instant::now();
        let mut abr = AbrController::new(50_000_000, true);
        let mut r = ReceiverReport {
            frags_received: 1000,
            frags_repaired: 51,
            ..Default::default()
        };
        assert_eq!(abr.on_report(&r, None, SENT, now).target_bps, 12_000_000);
        r.frags_received += 1000;
        r.frags_repaired += 100;
        assert!(
            !abr.on_report(&r, None, SENT, now + Duration::from_secs(1))
                .changed
        );
        r.frags_received += 850;
        r.frags_lost += 150;
        assert_eq!(
            abr.on_report(&r, None, SENT, now + Duration::from_secs(3))
                .target_bps,
            8_000_000
        );
    }

    #[test]
    fn extended_ladder_reaches_fifty_and_obeys_disabled_ceiling() {
        let mut abr = AbrController::new(50_000_000, true);
        let now = Instant::now();
        let mut r = ReceiverReport::default();
        let mut rungs = Vec::new();
        for tick in 0..=150 {
            r.frags_received += 1000;
            let d = abr.on_report(&r, None, SENT, now + Duration::from_millis(tick * 500));
            if d.changed {
                rungs.push(d.target_bps);
            }
        }
        assert_eq!(
            rungs,
            [20_000_000, 25_000_000, 30_000_000, 40_000_000, 50_000_000]
        );
        let mut fixed = AbrController::new(40_000_000, false);
        assert_eq!(fixed.current_bps(), 40_000_000);
        assert_eq!(fixed.set_ceiling(50_000_000).target_bps, 50_000_000);
    }

    #[test]
    fn repairs_prevent_clean_upgrade_and_epoch_reset_uses_new_counters() {
        let mut abr = AbrController::new(50_000_000, true);
        let now = Instant::now();
        let mut r = ReceiverReport {
            stream_epoch: 1,
            ..Default::default()
        };
        for tick in 0..=40 {
            r.frags_received += 1000;
            r.frags_repaired += 10;
            assert!(
                !abr.on_report(&r, None, SENT, now + Duration::from_millis(tick * 500))
                    .changed
            );
        }
        let restarted = ReceiverReport {
            stream_epoch: 2,
            frags_received: 800,
            frags_lost: 200,
            ..Default::default()
        };
        assert_eq!(
            abr.on_report(&restarted, None, SENT, now + Duration::from_secs(21))
                .target_bps,
            10_000_000
        );
    }

    /// Over USB a partial frame is one still arriving and nothing is lost on
    /// the cable. The iPad's loss figures must not cut the bitrate.
    #[test]
    fn usb_ignores_fragment_loss_and_partial_frames() {
        let mut abr = AbrController::new(20_000_000, true);
        let now = Instant::now();
        let mut r = ReceiverReport {
            frags_received: 600,
            frags_lost: 400,
            frags_repaired: 100,
            assembler_depth: 5,
            ..Default::default()
        };
        assert!(!abr.on_report(&r, Some(0), SENT, now).changed);
        r.frags_received += 600;
        r.frags_lost += 400;
        assert!(
            !abr.on_report(&r, Some(0), SENT, now + Duration::from_secs(4))
                .changed
        );
        assert_eq!(abr.current_bps(), 15_000_000);
        // The same report over WiFi is heavy loss.
        let mut wifi = AbrController::new(20_000_000, true);
        assert_eq!(wifi.on_report(&r, None, SENT, now).target_bps, 10_000_000);
    }

    /// A tunnel that drops frames in every other report is overloaded
    /// too. Requiring two reports in a row never stepped down: 1,200 frames
    /// dropped over 120 s left the stream at 15 Mbps.
    #[test]
    fn usb_steps_down_when_drops_alternate_with_clean_reports() {
        let mut abr = AbrController::new(20_000_000, true);
        let start = Instant::now();
        let mut r = ReceiverReport::default();
        let mut drops = 0;
        let mut rungs = Vec::new();
        for tick in 0..240u64 {
            r.frags_received += 500;
            if tick % 2 == 1 {
                drops += 10;
            }
            let d = abr.on_report(
                &r,
                Some(drops),
                SENT,
                start + Duration::from_millis(500 * tick),
            );
            if d.changed {
                rungs.push((500 * tick, d.target_bps));
            }
        }
        assert_eq!(drops, 1_200);
        assert_eq!(
            rungs.first(),
            Some(&(1_500, 12_000_000)),
            "steps down within two seconds, one rung"
        );
        assert!(
            rungs.windows(2).all(|pair| pair[0].1 > pair[1].1),
            "never steps up while dropping: {rungs:?}"
        );
        assert_eq!(abr.current_bps(), 4_000_000);
    }

    /// A tunnel that keeps dropping frames is too slow for the stream: one
    /// rung down, but not for a single burst or bursts far apart.
    #[test]
    fn usb_steps_down_one_rung_only_when_the_tunnel_keeps_dropping() {
        let mut abr = AbrController::new(20_000_000, true);
        let start = Instant::now();
        let mut r = ReceiverReport::default();
        let mut decide = |drops: u64, ms: u64| {
            r.frags_received += 500;
            abr.on_report(&r, Some(drops), SENT, start + Duration::from_millis(ms))
        };
        assert!(!decide(0, 0).changed);
        assert!(!decide(3, 500).changed, "one burst is not a slow link");
        assert!(!decide(3, 1000).changed);
        assert!(!decide(3, 1500).changed);
        assert!(
            !decide(5, 2000).changed,
            "bursts three reports apart neither"
        );
        let down = decide(9, 2500);
        assert!(down.changed, "two of the last three reports dropped");
        assert_eq!(down.target_bps, 12_000_000, "one rung at a time");
        assert!(!decide(12, 3000).changed, "cooldown");
        // Clean reports without drops let it recover after the clean window.
        let mut ms = 3500;
        let mut stepped_up = false;
        while ms < 40_000 && !stepped_up {
            stepped_up = decide(12, ms).changed;
            ms += 500;
        }
        assert!(stepped_up);
        assert_eq!(abr.current_bps(), 15_000_000);
    }

    /// A refused send steps one rung down at once, and the loss reports of
    /// the datagrams it lost wait out the cooldown instead of stepping again.
    #[test]
    fn a_refused_send_steps_down_at_once_and_reports_wait_the_cooldown() {
        let mut abr = AbrController::new(20_000_000, true);
        let t0 = Instant::now();
        let d = abr.on_send_refused(t0);
        assert_eq!((d.target_bps, d.changed), (12_000_000, true));
        let d = abr.on_report(&report(950, 50, 0), None, SENT, t0 + Duration::from_secs(1));
        assert!(!d.changed, "the same loss, inside the cooldown");
        assert_eq!(abr.current_bps(), 12_000_000);

        let d = abr.on_send_refused(t0 + Duration::from_secs(2));
        assert!(!d.changed, "a refusal waits out the cooldown too");
        assert_eq!(abr.current_bps(), 12_000_000);

        let mut floor = AbrController::new(4_000_000, true);
        assert!(!floor.on_send_refused(t0).changed);
        let mut disabled = AbrController::new(20_000_000, false);
        assert!(!disabled.on_send_refused(t0).changed);
        assert_eq!(disabled.current_bps(), 20_000_000);
    }

    /// Episodes of refused sends a little over a second apart each ask for
    /// a step, but steps come at most once per cooldown: not 15 Mbps down to
    /// the floor in five seconds.
    #[test]
    fn refusal_episodes_step_at_most_once_per_cooldown() {
        let mut abr = AbrController::new(20_000_000, true);
        let t0 = Instant::now();
        let mut steps = Vec::new();
        for n in 0..5u64 {
            let at = Duration::from_millis(1_100 * n);
            if abr.on_send_refused(t0 + at).changed {
                steps.push((at.as_millis(), abr.current_bps()));
            }
        }
        assert_eq!(steps, [(0, 12_000_000), (3_300, 10_000_000)]);
    }

    /// A receiver report that just stepped down starts the cooldown: a
    /// refusal right after it doesn't step again for the same congestion.
    #[test]
    fn a_refusal_right_after_a_report_downgrade_waits_the_cooldown() {
        let mut abr = AbrController::new(20_000_000, true);
        let t0 = Instant::now();
        let d = abr.on_report(&report(950, 50, 0), None, SENT, t0);
        assert_eq!((d.target_bps, d.changed), (12_000_000, true));
        assert!(!abr.on_send_refused(t0 + Duration::from_millis(500)).changed);
        assert!(
            !abr.on_send_refused(t0 + Duration::from_millis(2_900))
                .changed
        );
        let d = abr.on_send_refused(t0 + Duration::from_millis(3_100));
        assert_eq!((d.target_bps, d.changed), (10_000_000, true));
    }

    /// Feeds one clean report a second from `from` to `to` (in s from
    /// `t0`), with counters continuing from `counter`. The changes, as
    /// (second, target).
    fn clean_reports(
        abr: &mut AbrController,
        t0: Instant,
        counter: &mut u32,
        seconds: std::ops::Range<u64>,
    ) -> Vec<(u64, u32)> {
        let mut changes = Vec::new();
        let lost = abr.prev_cumulative.map_or(0, |prev| prev.frags_lost);
        for second in seconds {
            *counter += 1_000;
            let d = abr.on_report(
                &report(*counter, lost, 0),
                None,
                SENT,
                t0 + Duration::from_secs(second),
            );
            if d.changed {
                changes.push((second, d.target_bps));
            }
        }
        changes
    }

    #[test]
    fn a_step_up_waits_30_s_after_a_change_while_the_encoder_reopens() {
        // In place: 15 s clean from the first clean report, at 1 s; then a
        // rung per 15 s. Reopening: 30 s after the change, then a rung per
        // 30 s.
        for (reopens, first_up, wait) in [(false, 16, 15), (true, 30, 30)] {
            let mut abr = AbrController::new(50_000_000, true);
            abr.encoder_reopens(reopens);
            let t0 = Instant::now();
            // Loss steps 15 -> 12 Mbps at 0 s; clean from then on.
            assert!(abr.on_report(&report(980, 30, 0), None, SENT, t0).changed);
            let mut counter = 980;
            let changes = clean_reports(&mut abr, t0, &mut counter, 1..80);
            assert_eq!(changes[0], (first_up, 15_000_000), "reopens={reopens}");
            // Then one rung per wait, the clean window being shorter.
            let gaps: Vec<u64> = changes
                .windows(2)
                .map(|pair| pair[1].0 - pair[0].0)
                .collect();
            assert!(
                gaps.iter().all(|&gap| gap == wait),
                "reopens={reopens}: {changes:?}"
            );
        }
    }

    #[test]
    fn a_probe_undone_soon_doubles_the_wait_and_one_that_holds_resets_it() {
        let mut abr = AbrController::new(50_000_000, true);
        abr.encoder_reopens(true);
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut counter = 980;
        let mut lost = 30;
        // Steps down at 0 s, then probes up once the wait is over, and each
        // probe is lost 4 s later, on a link that cannot carry it.
        assert!(
            abr.on_report(&report(980, 30, 0), None, SENT, at(0))
                .changed
        );
        let mut downs = vec![0u64];
        let mut ups = Vec::new();
        let mut second = 1;
        while second < 600 {
            let since_down = second - downs.last().unwrap();
            let lossy = ups
                .last()
                .is_some_and(|&up: &u64| up > *downs.last().unwrap() && second - up == 4);
            counter += 1_000;
            if lossy {
                lost += 50;
            }
            let d = abr.on_report(&report(counter, lost, 0), None, SENT, at(second));
            if d.changed {
                if lossy {
                    downs.push(second);
                } else {
                    ups.push(second);
                }
            }
            let _ = since_down;
            second += 1;
        }
        let waits: Vec<u64> = ups
            .iter()
            .map(|up| up - downs.iter().rev().find(|down| *down < up).unwrap())
            .collect();
        assert_eq!(waits, [30, 60, 120, 120, 120, 120], "{ups:?} {downs:?}");
        // A probe that holds 30 s: the next one waits 30 s again.
        let mut abr = AbrController::new(50_000_000, true);
        abr.encoder_reopens(true);
        assert!(
            abr.on_report(&report(980, 30, 0), None, SENT, at(0))
                .changed
        );
        let mut counter = 980;
        let ups = clean_reports(&mut abr, t0, &mut counter, 1..31);
        assert_eq!(ups, [(30, 15_000_000)]);
        assert!(
            abr.on_report(&report(counter + 900, 60, 0), None, SENT, at(32))
                .changed
        );
        counter += 900;
        // Undone at 32 s: the wait doubles to 60 s.
        assert_eq!(clean_reports(&mut abr, t0, &mut counter, 33..95)[0].0, 92);
        // That probe holds; after 30 s the wait is 30 s again.
        let ups = clean_reports(&mut abr, t0, &mut counter, 95..160);
        assert_eq!(ups, [(122, 20_000_000), (152, 25_000_000)]);
    }

    #[test]
    fn steps_down_and_in_place_encoders_are_not_held() {
        // A reopening encoder steps down as before: at once, then 3 s apart.
        let mut abr = AbrController::new(50_000_000, true);
        abr.encoder_reopens(true);
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let (mut counter, mut lost) = (0, 0);
        let mut downs = Vec::new();
        for ms in (0..10_000).step_by(1_000) {
            counter += 1_000;
            lost += 50;
            if abr
                .on_report(&report(counter, lost, 0), None, SENT, at(ms))
                .changed
            {
                downs.push((ms, abr.current_bps()));
            }
        }
        assert_eq!(
            downs,
            [
                (0, 12_000_000),
                (3_000, 10_000_000),
                (6_000, 8_000_000),
                (9_000, 6_000_000)
            ]
        );
        // A refused send too.
        let d = abr.on_send_refused(at(12_000));
        assert_eq!((d.target_bps, d.changed), (4_000_000, true));
        // An encoder that takes the bitrate in place keeps the 15 s wait:
        // 15 s clean from the first clean report.
        abr.encoder_reopens(false);
        let ups = clean_reports(&mut abr, at(12_000), &mut counter, 1..17);
        assert_eq!(ups, [(16, 6_000_000)]);
    }

    /// A link that carries `capacity` bps: each second, the fragments over
    /// it are lost. `capacity_at` gives it by second. The steps, by second.
    fn on_a_link(reopens: bool, seconds: u64, capacity_at: impl Fn(u64) -> u32) -> Vec<(u64, u32)> {
        let mut abr = AbrController::new(50_000_000, true);
        abr.encoder_reopens(reopens);
        let t0 = Instant::now();
        let (mut received, mut lost) = (0u32, 0u32);
        let mut steps = Vec::new();
        for second in 0..seconds {
            let rate = abr.current_bps();
            let capacity = capacity_at(second);
            // A fragment a kilobit: rate in kbit per second.
            let sent = rate / 1_000;
            let over = rate.saturating_sub(capacity) / 1_000;
            received += sent - over;
            lost += over;
            let d = abr.on_report(
                &report(received, lost, 0),
                None,
                SENT,
                t0 + Duration::from_secs(second),
            );
            if d.changed {
                steps.push((second, d.target_bps));
            }
        }
        steps
    }

    #[test]
    fn a_link_just_below_the_next_rung_probes_less_often_while_the_encoder_reopens() {
        // 11 Mbps: 10 Mbps holds, every probe to 12 Mbps is lost.
        let minutes = 30;
        let steady = on_a_link(false, minutes * 60, |_| 11_000_000);
        let reopening = on_a_link(true, minutes * 60, |_| 11_000_000);
        let per_minute = |steps: &[(u64, u32)]| steps.len() as f64 / minutes as f64;
        eprintln!(
            "steps a minute at 11 Mbps: {:.2} in place, {:.2} reopening",
            per_minute(&steady),
            per_minute(&reopening)
        );
        // In place: a probe and its undoing every 15 s plus a few.
        assert!(per_minute(&steady) >= 6.0, "{steady:?}");
        // Reopening: about one probe and its undoing every 2 minutes once
        // the wait reaches its cap.
        assert!(per_minute(&reopening) <= 1.2, "{reopening:?}");
        // Both settle on 10 Mbps between probes and never stay above the
        // link.
        for steps in [&steady, &reopening] {
            assert!(steps.iter().all(|&(_, bps)| bps <= 12_000_000), "{steps:?}");
        }
        // Capacity that comes back: the reopening encoder still climbs, a
        // rung per 30 s.
        let recovered = on_a_link(
            true,
            400,
            |second| if second < 60 { 7_000_000 } else { 60_000_000 },
        );
        let after: Vec<_> = recovered
            .iter()
            .filter(|(second, _)| *second >= 60)
            .collect();
        assert_eq!(
            after.last().map(|(_, bps)| *bps),
            Some(50_000_000),
            "{recovered:?}"
        );
    }

    /// Reports every 500 ms from `t0` over `ticks`, counters continuing
    /// from `r`, with `jitter_us`; `frames` gives each tick's frames the PC
    /// sent and whether any arrived. The link is USB when `usb`. The
    /// changes, as (ms, target).
    fn half_second_reports(
        abr: &mut AbrController,
        t0: Instant,
        r: &mut ReceiverReport,
        usb: bool,
        ticks: std::ops::Range<u64>,
        frames: impl Fn(u64) -> (u32, bool),
        jitter_us: impl Fn(u64) -> u32,
    ) -> Vec<(u64, u32)> {
        let mut changes = Vec::new();
        for tick in ticks {
            let (sent, arrived) = frames(tick);
            if arrived {
                r.frags_received += 500;
            }
            r.jitter_us = jitter_us(tick);
            let d = abr.on_report(
                r,
                usb.then_some(0),
                sent,
                t0 + Duration::from_millis(500 * tick),
            );
            if d.changed {
                changes.push((500 * tick, d.target_bps));
            }
        }
        changes
    }

    /// Jitter between 15 and 110 ms, as a QSV encode swinging from 10 to
    /// 400 ms gave a field session over the cable.
    fn encode_jitter(tick: u64) -> u32 {
        15_001 + (tick as u32 * 37_000) % 95_000
    }

    /// Over USB the iPad's jitter is the PC's encode time varying. With no
    /// dropped frames it neither steps down nor holds back a step up.
    #[test]
    fn usb_jitter_alone_neither_steps_down_nor_blocks_a_step_up() {
        let mut abr = AbrController::new(20_000_000, true);
        let mut r = ReceiverReport::default();
        let changes = half_second_reports(
            &mut abr,
            Instant::now(),
            &mut r,
            true,
            0..60,
            |_| (SENT, true),
            encode_jitter,
        );
        assert_eq!(changes, [(15_000, 20_000_000)]);
    }

    struct WifiFrame {
        capture_us: u64,
        encode_us: u64,
        path_us: u64,
        wait_us: u64,
        fragments: u16,
    }

    struct WifiPacket {
        header: MediaHeader,
        sent_us: u64,
        arrival_us: u64,
        wait: Duration,
    }

    fn wifi_packets(frames: impl Iterator<Item = WifiFrame>, until_us: u64) -> Vec<WifiPacket> {
        let mut packets = Vec::new();
        let mut last_send_us = 0;
        for (index, frame) in frames.enumerate() {
            let seq = index as u32 + 1;
            let first_send_us = (frame.capture_us + frame.encode_us).max(last_send_us + 100);
            if first_send_us > until_us {
                break;
            }
            for frag_index in 0..frame.fragments {
                last_send_us = first_send_us + frame.wait_us + u64::from(frag_index) * 50;
                let header = MediaHeader {
                    session_id: 1,
                    stream_epoch: 1,
                    frame_seq: seq,
                    frag_index,
                    frag_count: frame.fragments,
                    is_keyframe: seq == 1 || frame.fragments > 1,
                    is_retransmit: false,
                    capture_ts_us: frame.capture_us,
                    payload_len: 1,
                };
                let wait = Duration::from_micros(if frag_index == 0 { frame.wait_us } else { 0 });
                packets.push(WifiPacket {
                    header,
                    sent_us: last_send_us,
                    arrival_us: last_send_us + frame.path_us,
                    wait,
                });
            }
        }

        packets
    }

    /// Take sender and receiver snapshots at the same report time. A report
    /// can cut through a burst or leave a sent fragment in flight.
    fn wifi_jitter_reports(
        packets: &[WifiPacket],
        first_report_us: u64,
        ticks: u64,
        reported_loss: u32,
    ) -> Vec<(u64, u32)> {
        let mut abr = AbrController::new(20_000_000, true);
        let mut ipad = Reassembler::new();
        let t0 = Instant::now();
        let mut sends = packets.iter().peekable();
        let mut arrivals = packets.iter().peekable();
        let mut changes = Vec::new();
        for tick in 0..ticks {
            let report_us = first_report_us + 500_000 * tick;
            let mut frames_sent = 0;
            while sends
                .peek()
                .is_some_and(|packet| packet.sent_us <= report_us)
            {
                let &WifiPacket {
                    header,
                    sent_us,
                    wait,
                    ..
                } = sends.next().unwrap();
                abr.note_udp_fragment_sent(
                    1,
                    header.frame_seq,
                    header.capture_ts_us,
                    sent_us,
                    header.frag_count,
                    wait,
                );
                frames_sent += u32::from(header.frag_index + 1 == header.frag_count);
            }
            while arrivals
                .peek()
                .is_some_and(|packet| packet.arrival_us <= report_us)
            {
                let &WifiPacket {
                    header, arrival_us, ..
                } = arrivals.next().unwrap();
                ipad.add_media(header, &[0], t0 + Duration::from_micros(arrival_us));
            }
            let counters = ipad.counters();
            assert_eq!(counters.frags_lost, 0);
            // Vary the reported loss with the timing samples held fixed.
            let report = ReceiverReport {
                stream_epoch: counters.stream_epoch,
                highest_seq: counters.highest_seq,
                frags_received: counters.frags_received as u32 - reported_loss,
                frags_lost: reported_loss,
                jitter_us: counters.jitter_us,
                assembler_depth: counters.assembler_depth,
                ..Default::default()
            };
            let d = abr.on_report(
                &report,
                None,
                frames_sent,
                t0 + Duration::from_micros(report_us),
            );
            if d.changed {
                changes.push((500 * tick, d.target_bps));
            }
        }
        changes
    }

    #[test]
    fn clean_wifi_with_an_uneven_encoder_reaches_its_ceiling_at_every_report_phase() {
        for (fps, slow_us) in [(30, 65_000), (30, 67_500), (60, 65_000), (120, 65_000)] {
            for keyframes in [false, true] {
                let frames = (0..).map(|n| WifiFrame {
                    capture_us: n * 1_000_000 / fps,
                    encode_us: if n % 2 == 0 { slow_us } else { 36_000 },
                    path_us: 20_000,
                    wait_us: 0,
                    fragments: if keyframes && n % (2 * fps) == 0 {
                        24
                    } else {
                        1
                    },
                });
                let packets = wifi_packets(frames, 17_000_000);
                // Between these phase boundaries, all 32 reports see the
                // same set of sends and arrivals, even inside a keyframe.
                let mut phases = vec![0];
                phases.extend(
                    packets
                        .iter()
                        .flat_map(|packet| [packet.sent_us, packet.arrival_us])
                        .map(|time| time % 500_000),
                );
                phases.sort_unstable();
                phases.dedup();
                for phase in phases {
                    assert_eq!(
                        wifi_jitter_reports(&packets, 1_000_000 + phase, 32, 0),
                        [(15_000, 20_000_000)],
                        "{fps} fps, slow encode {slow_us} us, phase {phase} us, keyframes {keyframes}",
                    );
                }
            }
        }
    }

    #[test]
    fn clean_wifi_with_an_uneven_encoder_and_path_variation_reaches_its_ceiling() {
        for random_path in [false, true] {
            let mut seed = 42u64;
            let frames = (0..).map(|n| {
                let variation_us = if random_path {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    1_000 + (seed >> 32) % 4_001
                } else {
                    5_000 - n % 2 * 4_000
                };
                WifiFrame {
                    capture_us: n * 1_000_000 / 30,
                    encode_us: if n % 2 == 0 { 65_000 } else { 36_000 },
                    path_us: 20_000 + variation_us,
                    wait_us: 0,
                    fragments: 1,
                }
            });
            let packets = wifi_packets(frames, 17_000_000);
            for phase_us in [0, 123_000, 499_000] {
                assert_eq!(
                    wifi_jitter_reports(&packets, 1_000_000 + phase_us, 32, 0),
                    [(15_000, 20_000_000)],
                    "random path: {random_path}, phase: {phase_us} us",
                );
            }
        }
    }

    #[test]
    fn wifi_clean_jitter_margin_is_inclusive() {
        let t0 = Instant::now();
        for (excess_us, clean) in [(5_000, true), (5_001, false)] {
            let mut abr = AbrController::new(20_000_000, true);
            abr.on_report(&report(1, 0, 0), None, 1, t0);
            abr.note_udp_fragment_sent(0, 2, 0, 0, 1, Duration::ZERO);
            abr.note_udp_fragment_sent(0, 3, 0, 240_000, 1, Duration::ZERO);
            assert_eq!(abr.send_jitter.peak_us, 15_000);
            let r = ReceiverReport {
                jitter_us: 15_000 + excess_us,
                ..report(3, 0, 0)
            };
            assert!(!abr.on_report(&r, None, 2, t0 + NO_PROGRESS_GRACE).changed);
            assert_eq!(abr.clean_since, clean.then_some(t0), "{excess_us} us");
        }
    }

    #[test]
    fn network_jitter_on_wifi_steps_down_one_rung_per_cooldown() {
        let frames = (0..).map(|n| WifiFrame {
            capture_us: n * 42_000,
            encode_us: 36_000,
            path_us: 10_000 + n % 2 * 30_000,
            wait_us: 0,
            fragments: 1,
        });
        assert_eq!(
            wifi_jitter_reports(&wifi_packets(frames, 10_500_000), 1_000_000, 20, 0),
            [
                (0, 12_000_000),
                (3_000, 10_000_000),
                (6_000, 8_000_000),
                (9_000, 6_000_000)
            ]
        );
    }

    fn uneven_wifi_frames(wait_us: impl Fn(u64) -> u64) -> impl Iterator<Item = WifiFrame> {
        (0..).map(move |n| WifiFrame {
            capture_us: n * 70_000,
            encode_us: [
                36_000, 65_000, 36_000, 65_000, 65_000, 36_000, 65_000, 36_000,
            ][(n % 8) as usize],
            path_us: 10_000 + n % 2 * 30_000,
            wait_us: wait_us(n),
            fragments: 1,
        })
    }

    #[test]
    fn uneven_encoding_and_path_delay_step_down_only_with_corroboration() {
        let packets = wifi_packets(uneven_wifi_frames(|_| 0), 21_500_000);
        assert!(wifi_jitter_reports(&packets, 1_000_000, 42, 0).is_empty());
        assert_eq!(
            wifi_jitter_reports(
                &wifi_packets(
                    uneven_wifi_frames(|n| if n == 0 { 5_000 } else { 0 }),
                    21_500_000
                ),
                1_000_000,
                42,
                0
            ),
            [(0, 12_000_000)]
        );
        // Exactly 200 fragments arrive by this report. Report one of them
        // as lost to exercise the 0.5% threshold with the same jitter.
        assert_eq!(
            wifi_jitter_reports(&packets, 14_020_000, 1, 1),
            [(0, 12_000_000)]
        );
    }

    #[test]
    fn isolated_one_millisecond_waits_do_not_corroborate_jitter() {
        let frames = uneven_wifi_frames(|n| {
            if n * 70_000 % 3_000_000 < 70_000 {
                1_000
            } else {
                0
            }
        });
        assert!(
            wifi_jitter_reports(&wifi_packets(frames, 21_500_000), 1_000_000, 42, 0).is_empty()
        );
    }

    #[test]
    fn fragment_loss_or_repair_corroborates_jitter_at_half_a_percent() {
        for repairs in [false, true] {
            for (total, events, step_down) in [(240, 1, false), (200, 1, true), (240, 2, true)] {
                let mut abr = AbrController::new(20_000_000, true);
                abr.note_udp_fragment_sent(0, 1, 0, 0, 1, Duration::ZERO);
                abr.note_udp_fragment_sent(0, 2, 0, 16, 1, Duration::ZERO);
                let r = ReceiverReport {
                    jitter_us: 15_001,
                    frags_received: if repairs { total } else { total - events },
                    frags_lost: if repairs { 0 } else { events },
                    frags_repaired: if repairs { events } else { 0 },
                    ..Default::default()
                };
                assert_eq!(
                    abr.on_report(&r, None, SENT, Instant::now()).changed,
                    step_down,
                    "repairs={repairs}, events={events}, total={total}",
                );
            }
        }
    }

    #[test]
    fn each_report_takes_the_sender_peak_and_preserves_the_filter() {
        let mut abr = AbrController::new(20_000_000, true);
        let t0 = Instant::now();
        abr.note_udp_fragment_sent(1, 1, 0, 36_000, 1, Duration::ZERO);
        abr.note_udp_fragment_sent(1, 2, 0, 68_000, 2, Duration::ZERO);
        abr.note_udp_fragment_sent(1, 2, 0, 68_000, 2, Duration::ZERO);
        assert_eq!(abr.send_jitter.peak_us, 2_000);
        assert_eq!(abr.send_jitter.jitter_us, 1_875.0);
        let r = ReceiverReport {
            stream_epoch: 1,
            frags_received: 3,
            jitter_us: 17_000,
            ..Default::default()
        };
        assert!(!abr.on_report(&r, None, 2, t0).changed);
        assert_eq!(abr.send_jitter.peak_us, 1_875);

        abr.note_udp_fragment_sent(2, 1, 0, 36_000, 1, Duration::ZERO);
        assert_eq!(abr.send_jitter.peak_us, 0);
        abr.note_udp_fragment_sent(2, 2, 0, 68_000, 1, Duration::ZERO);
        assert_eq!(abr.send_jitter.peak_us, 2_000);
        abr.new_session(None);
        assert_eq!(abr.send_jitter.peak_us, 0);
        assert!(abr.send_jitter.previous_transit_us.is_none());
    }

    #[test]
    fn wifi_reports_from_the_previous_epoch_leave_sender_samples_and_clean_streak_alone() {
        let mut abr = AbrController::new(20_000_000, true).with_stream_epoch(2);
        abr.new_session(None);
        let t0 = Instant::now();
        let old = ReceiverReport {
            stream_epoch: 1,
            frags_received: 100,
            jitter_us: 28_000,
            ..Default::default()
        };
        assert!(!abr.on_report(&old, None, 0, t0).changed);
        assert!(abr.prev_cumulative.is_none());
        assert!(abr.clean_since.is_none());

        abr.note_udp_fragment_sent(2, 1, 0, 36_000, 1, Duration::ZERO);
        assert!(!abr.on_report(&old, None, 1, t0 + NO_PROGRESS_GRACE).changed);
        assert_eq!(abr.send_jitter.complete_since_report, 1);

        let current = ReceiverReport {
            stream_epoch: 2,
            frags_received: 1,
            ..Default::default()
        };
        let clean_start = t0 + Duration::from_secs(1);
        assert!(!abr.on_report(&current, None, 1, clean_start).changed);
        assert_eq!(abr.clean_since, Some(clean_start));

        abr.note_udp_fragment_sent(2, 2, 0, 68_000, 1, Duration::ZERO);
        abr.note_udp_fragment_sent(2, 3, 0, 68_000, 1, Duration::ZERO);
        let delayed = clean_start + NO_PROGRESS_GRACE;
        assert!(!abr.on_report(&old, None, 2, delayed).changed);
        assert_eq!(abr.send_jitter.peak_us, 2_000);
        assert_eq!(abr.send_jitter.complete_since_report, 2);
        assert_eq!(abr.prev_cumulative, Some(current));
        assert_eq!(abr.last_report_at, Some(clean_start));
        assert_eq!(abr.clean_since, Some(clean_start));
    }

    #[test]
    fn send_jitter_and_report_counts_reset_at_sequence_wrap_in_the_same_epoch() {
        let mut abr = AbrController::new(20_000_000, true);
        let t0 = Instant::now();
        abr.note_udp_fragment_sent(1, u32::MAX - 1, 0, 36_000, 1, Duration::ZERO);
        abr.note_udp_fragment_sent(1, u32::MAX, 0, 68_000, 1, SOCKET_WAIT_MIN);
        assert!(abr.send_jitter.peak_us > 1_000);
        let mut r = ReceiverReport {
            stream_epoch: 1,
            highest_seq: u32::MAX,
            frags_received: 2,
            ..Default::default()
        };
        abr.on_report(&r, None, 2, t0);
        abr.note_udp_fragment_sent(1, 0, 0, 65_000, 1, Duration::ZERO);
        assert_eq!(abr.send_jitter.peak_us, 0);
        assert_eq!(abr.send_jitter.complete_since_report, 1);
        r.highest_seq = 0;
        r.frags_received = 1;
        r.jitter_us = 16_000;
        assert_eq!(
            abr.on_report(&r, None, 1, t0 + NO_PROGRESS_GRACE)
                .target_bps,
            12_000_000
        );
    }

    #[test]
    fn alternating_socket_waits_are_congestion_and_do_not_inflate_sender_jitter() {
        let mut abr = AbrController::new(20_000_000, true);
        for seq in 1..=120 {
            let wait = Duration::from_millis(30 * u64::from(seq % 2));
            abr.note_udp_fragment_sent(1, seq, 0, 36_000 + wait.as_micros() as u64, 1, wait);
        }
        assert_eq!(abr.send_jitter.peak_us, 0);
        let r = ReceiverReport {
            stream_epoch: 1,
            highest_seq: 120,
            frags_received: 119,
            jitter_us: 29_985,
            ..Default::default()
        };
        assert_eq!(
            abr.on_report(&r, None, SENT, Instant::now()).target_bps,
            12_000_000
        );
    }

    #[test]
    fn wifi_jitter_does_not_step_down_again_when_no_new_fragments_arrive() {
        let mut abr = AbrController::new(20_000_000, true);
        let t0 = Instant::now();
        abr.note_udp_fragment_sent(1, 1, 0, 36_000, 1, Duration::ZERO);
        let r = ReceiverReport {
            stream_epoch: 1,
            highest_seq: 1,
            frags_received: 1,
            jitter_us: 30_000,
            ..Default::default()
        };
        assert_eq!(abr.on_report(&r, None, 1, t0).target_bps, 12_000_000);
        assert!(!abr.on_report(&r, None, 0, t0 + DOWN_COOLDOWN).changed);
    }

    #[test]
    fn blackout_steps_down_after_grace_only_when_wifi_frames_were_sent() {
        let t0 = Instant::now();
        for (sent, frames_sent, drops) in [
            (SENT, SENT, None),
            (0, 0, None),
            (0, SENT, None),
            (SENT, SENT, Some(0)),
        ] {
            let mut abr = AbrController::new(20_000_000, true);
            abr.note_udp_fragment_sent(1, 1, 0, 36_000, 1, Duration::ZERO);
            let r = ReceiverReport {
                stream_epoch: 1,
                highest_seq: 1,
                frags_received: 1,
                jitter_us: 30_000,
                ..Default::default()
            };
            assert_eq!(abr.on_report(&r, drops, 1, t0).changed, drops.is_none());
            let mut seq = 1;
            let mut changes = Vec::new();
            // The report outage must discard the earlier no-progress
            // interval. The first fresh report starts a new grace period.
            for tick in [1, 2, 7, 8, 9, 10, 11, 12, 13, 14, 15] {
                for _ in 0..sent {
                    seq += 1;
                    abr.note_udp_fragment_sent(1, seq, 0, 36_000, 1, Duration::ZERO);
                }
                let at = t0 + Duration::from_millis(500 * tick);
                let d = abr.on_report(&r, drops, frames_sent, at);
                if d.changed {
                    changes.push((tick, d.target_bps));
                }
            }
            if sent > 0 && drops.is_none() {
                assert_eq!(changes, [(9, 10_000_000), (15, 8_000_000)]);
            } else {
                assert!(changes.is_empty());
            }
        }
    }

    /// A still screen sends about a frame a second, so every other report
    /// has none, and the PC sent none either. Those neither break the clean
    /// streak, which kept a field session at 4 Mbps for hours, nor start it.
    #[test]
    fn reports_without_frames_neither_break_nor_start_the_clean_streak() {
        // Loss steps 15 -> 12 Mbps at 0 ms, then frames on odd ticks only:
        // clean from 500 ms, so up at 15.5 s and again 15 s later.
        let t0 = Instant::now();
        let mut wifi = AbrController::new(20_000_000, true);
        let mut r = report(950, 50, 0);
        assert!(wifi.on_report(&r, None, SENT, t0).changed);
        let odd = |tick: u64| (u32::from(tick % 2 == 1), tick % 2 == 1);
        let changes = half_second_reports(&mut wifi, t0, &mut r, false, 1..80, odd, |_| 0);
        assert_eq!(changes, [(15_500, 15_000_000), (30_500, 20_000_000)]);

        let mut usb = AbrController::new(20_000_000, true);
        let mut r = ReceiverReport::default();
        let even = |tick: u64| (u32::from(tick.is_multiple_of(2)), tick.is_multiple_of(2));
        let changes = half_second_reports(&mut usb, t0, &mut r, true, 0..60, even, |_| 0);
        assert_eq!(changes, [(15_000, 20_000_000)]);

        // 20 s with no frames at all, then frames: up 15 s after the first.
        let mut idle = AbrController::new(20_000_000, true);
        let mut r = ReceiverReport::default();
        let after_20_s = |tick: u64| if tick >= 40 { (SENT, true) } else { (0, false) };
        let changes = half_second_reports(&mut idle, t0, &mut r, false, 0..80, after_20_s, |_| 0);
        assert_eq!(changes, [(35_000, 20_000_000)]);
    }

    /// A frame sent just before a report reaches the iPad after it: the
    /// next report counts it. The one without it is still a still screen's.
    #[test]
    fn a_frame_on_its_way_does_not_break_the_clean_streak() {
        // Sent on even ticks, arrived by odd ones: clean from 500 ms.
        let in_flight = |tick: u64| (u32::from(tick.is_multiple_of(2)), tick % 2 == 1);
        for usb in [false, true] {
            let mut abr = AbrController::new(20_000_000, true);
            let mut r = ReceiverReport::default();
            let changes = half_second_reports(
                &mut abr,
                Instant::now(),
                &mut r,
                usb,
                0..60,
                in_flight,
                |_| 0,
            );
            assert_eq!(changes, [(15_500, 20_000_000)], "usb: {usb}");
        }
    }

    #[test]
    fn wifi_empty_report_with_one_frame_in_flight_and_a_socket_wait_is_neutral() {
        let t0 = Instant::now();
        let mut abr = AbrController::new(20_000_000, true);
        let mut r = ReceiverReport::default();
        for tick in 0..=30 {
            let waited = if tick == 14 {
                SOCKET_WAIT_MIN
            } else {
                Duration::ZERO
            };
            let seq = tick + 1;
            abr.note_udp_fragment_sent(0, seq, 0, 36_000 + waited.as_micros() as u64, 1, waited);
            if waited.is_zero() {
                r.frags_received = seq;
                r.highest_seq = seq;
            }
            let d = abr.on_report(
                &r,
                None,
                1,
                t0 + Duration::from_millis(500 * u64::from(tick)),
            );
            assert_eq!(d.changed, tick == 30, "tick {tick}");
        }
        assert_eq!(abr.current_bps(), 20_000_000);
    }

    /// Over WiFi the PC kept sending for 3 s and nothing arrived, while the
    /// iPad's reports still did. It counts no loss for frames it saw none
    /// of, so reports without frames are the blackout's: the streak starts
    /// again. (Over USB the tunnel counts what it drops.)
    #[test]
    fn a_blackout_while_frames_are_sent_breaks_the_clean_streak() {
        // Clean from 0, nothing arrives from 10 s to 13 s: up 15 s after.
        let blackout = |tick: u64| (SENT, !(20..26).contains(&tick));
        let mut abr = AbrController::new(20_000_000, true);
        let mut r = ReceiverReport::default();
        let changes = half_second_reports(
            &mut abr,
            Instant::now(),
            &mut r,
            false,
            0..60,
            blackout,
            |_| 0,
        );
        assert_eq!(changes, [(28_000, 20_000_000)]);
    }

    /// Over USB a frame is lost only where the tunnel drops it. A 400 ms
    /// encode then a 10 ms one can leave two frames queued behind a stalled
    /// writer when the iPad reports: with no tunnel drops that report is
    /// neutral, and the step up comes at 15 s, not 20.5 s. Over WiFi the
    /// same two frames went missing: the streak starts again.
    #[test]
    fn usb_reports_without_frames_are_neutral_while_the_tunnel_drops_none() {
        // A frame each tick; at 5 s two sent and none arrived yet.
        let queued = |tick: u64| if tick == 10 { (2, false) } else { (1, true) };
        for (usb, up_at) in [(true, 15_000), (false, 20_500)] {
            let mut abr = AbrController::new(20_000_000, true);
            let mut r = ReceiverReport::default();
            let changes =
                half_second_reports(&mut abr, Instant::now(), &mut r, usb, 0..60, queued, |_| 0);
            assert_eq!(changes, [(up_at, 20_000_000)], "usb: {usb}");
        }
    }

    /// A new session's reports count from its start. A quick reconnect in
    /// the same stream epoch reported lower counters: the deltas came to
    /// nothing, that empty report kept the old session's clean streak, and
    /// the new session stepped up on its second report. The streak starts
    /// again with the new session; the bitrate stays.
    #[test]
    fn a_new_session_starts_the_clean_streak_again_and_keeps_the_bitrate() {
        for usb in [false, true] {
            let t0 = Instant::now();
            let mut abr = AbrController::new(20_000_000, true);
            assert!(abr.on_send_refused(t0).changed);
            // Clean from 500 ms to 14 s.
            let mut r = ReceiverReport::default();
            let all = |_| (SENT, true);
            let old = half_second_reports(&mut abr, t0, &mut r, usb, 1..29, all, |_| 0);
            assert!(old.is_empty());
            abr.new_session(usb.then_some(0));
            assert_eq!(abr.current_bps(), 12_000_000, "usb: {usb}");
            // The new session's first report has none of its frames yet.
            let mut r = ReceiverReport::default();
            let first_empty = |tick| if tick == 29 { (1, false) } else { (SENT, true) };
            let new = half_second_reports(&mut abr, t0, &mut r, usb, 29..80, first_empty, |_| 0);
            assert_eq!(new, [(30_000, 15_000_000)], "usb: {usb}");
        }
    }

    /// Over USB a report without frames, but with a frame the tunnel
    /// dropped, breaks the streak: up 15 s after it, not 15 s after the
    /// first report.
    #[test]
    fn a_tunnel_drop_in_a_report_without_frames_breaks_the_clean_streak() {
        let t0 = Instant::now();
        let mut abr = AbrController::new(20_000_000, true);
        let mut r = ReceiverReport::default();
        let mut changes = Vec::new();
        for tick in 0..60 {
            // At 5 s the one frame sent was the tunnel's one drop.
            let dropped = tick == 10;
            if !dropped {
                r.frags_received += 500;
            }
            let drops = u64::from(tick >= 10);
            let at = t0 + Duration::from_millis(500 * tick);
            let d = abr.on_report(&r, Some(drops), u32::from(dropped), at);
            if d.changed {
                changes.push((500 * tick, d.target_bps));
            }
        }
        assert_eq!(changes, [(20_500, 20_000_000)]);
    }

    /// Feeds one report a second over USB from `from` to `to` (in s from
    /// `t0`), counters continuing from `counter`, the tunnel's cumulative
    /// drops by second from `drops`. The changes, as (second, target).
    fn usb_reports(
        abr: &mut AbrController,
        t0: Instant,
        counter: &mut u32,
        seconds: std::ops::Range<u64>,
        drops: impl Fn(u64) -> u64,
    ) -> Vec<(u64, u32)> {
        let mut changes = Vec::new();
        for second in seconds {
            *counter += 1_000;
            let at = t0 + Duration::from_secs(second);
            let d = abr.on_report(&report(*counter, 0, 0), Some(drops(second)), SENT, at);
            if d.changed {
                changes.push((second, d.target_bps));
            }
        }
        changes
    }

    /// A probe failed on WiFi doubles the wait to 60 s. A session on the
    /// cable starts it again at 30 s after the last change; one on WiFi
    /// again keeps it.
    #[test]
    fn a_session_on_another_link_starts_the_probe_backoff_again() {
        for (usb, up_at) in [(true, 62), (false, 92)] {
            let mut abr = AbrController::new(50_000_000, true);
            abr.encoder_reopens(true);
            abr.new_session(None);
            let t0 = Instant::now();
            let at = |s: u64| t0 + Duration::from_secs(s);
            // Down at 0 s, a probe up at 30 s, undone at 32 s.
            assert!(
                abr.on_report(&report(980, 30, 0), None, SENT, at(0))
                    .changed
            );
            let mut counter = 980;
            let ups = clean_reports(&mut abr, t0, &mut counter, 1..31);
            assert_eq!(ups, [(30, 15_000_000)]);
            counter += 900;
            assert!(
                abr.on_report(&report(counter, 60, 0), None, SENT, at(32))
                    .changed
            );
            abr.new_session(usb.then_some(0));
            let ups = if usb {
                usb_reports(&mut abr, t0, &mut counter, 33..100, |_| 0)
            } else {
                clean_reports(&mut abr, t0, &mut counter, 33..100)
            };
            assert_eq!(ups[0], (up_at, 15_000_000), "usb: {usb}");
        }
    }

    /// A probe made on WiFi, then a session on the cable that steps down
    /// within 30 s of it: that step down did not undo the probe, so the
    /// next waits 30 s, not 60.
    #[test]
    fn a_step_down_on_another_link_does_not_undo_the_probe() {
        let mut abr = AbrController::new(50_000_000, true);
        abr.encoder_reopens(true);
        abr.new_session(None);
        let t0 = Instant::now();
        assert!(abr.on_report(&report(980, 30, 0), None, SENT, t0).changed);
        let mut counter = 980;
        let ups = clean_reports(&mut abr, t0, &mut counter, 1..31);
        assert_eq!(ups, [(30, 15_000_000)]);
        abr.new_session(Some(0));
        // The tunnel drops frames at 32 s and 33 s: down at 33 s.
        let drops = |second: u64| match second {
            ..32 => 0,
            32 => 5,
            _ => 10,
        };
        let changes = usb_reports(&mut abr, t0, &mut counter, 31..90, drops);
        assert_eq!(changes, [(33, 12_000_000), (63, 15_000_000)]);
    }

    /// The tunnel drops frames between the session starting and the iPad's
    /// first report, and again before the next: two of its first two
    /// reports dropped frames, so it steps down. Counted from the first
    /// report instead, only the second did.
    #[test]
    fn a_new_usb_session_counts_tunnel_drops_from_its_start() {
        let mut abr = AbrController::new(20_000_000, true);
        let t0 = Instant::now();
        abr.new_session(Some(100));
        let mut counter = 0;
        let drops = |second: u64| if second == 0 { 105 } else { 110 };
        let changes = usb_reports(&mut abr, t0, &mut counter, 0..3, drops);
        assert_eq!(changes, [(1, 12_000_000)]);
    }

    /// Wi-Fi with a queue of 600 KB that carries `carries(second)` Mbps, or
    /// nothing, for so many half seconds: the bitrate after each report. The
    /// PC sends all of its bitrate and the iPad reports what arrived.
    fn on_wifi(half_seconds: u32, carries: impl Fn(f64) -> f64) -> Vec<u32> {
        on_wifi_up_to(15_000_000, half_seconds, carries)
    }

    fn on_wifi_up_to(limit_bps: u32, half_seconds: u32, carries: impl Fn(f64) -> f64) -> Vec<u32> {
        const DATAGRAM: f64 = 1200.0 * 8.0;
        const QUEUE: f64 = 600.0 * 1024.0 * 8.0;
        let mut abr = AbrController::new(limit_bps, true);
        abr.new_session(None);
        abr.datagrams_of(1200);
        let t0 = Instant::now();
        let (mut sent, mut queue, mut arrived, mut lost) = (0.0, 0.0, 0.0, 0.0f64);
        (1..=half_seconds)
            .map(|half| {
                let mut waits = Duration::ZERO;
                for ms in 0..500 {
                    let second = f64::from(half - 1) / 2.0 + f64::from(ms) / 1000.0;
                    let sends = f64::from(abr.current_bps()) / 1000.0;
                    let datagrams = |bits: f64| (bits / DATAGRAM) as u32;
                    for _ in datagrams(sent)..datagrams(sent + sends) {
                        let at = u64::from(half * 500 + ms) * 1000;
                        abr.note_udp_fragment_sent(0, half, at, at, 1, Duration::ZERO);
                    }
                    sent += sends;
                    queue += sends;
                    let through = f64::min(queue, carries(second) * 1000.0);
                    queue -= through;
                    arrived += through;
                    lost += (queue - QUEUE).max(0.0);
                    queue = queue.min(QUEUE);
                    waits = if through > 0.0 {
                        Duration::from_secs_f64(queue / through / 1000.0)
                    } else {
                        waits + Duration::from_millis(1)
                    };
                }
                let report = ReceiverReport {
                    highest_seq: half,
                    ..report((arrived / DATAGRAM) as u32, (lost / DATAGRAM) as u32, 0)
                };
                let now = t0 + Duration::from_millis(500) * half;
                abr.pictures_wait(waits, now);
                abr.on_report(&report, None, SENT, now);
                abr.current_bps()
            })
            .collect()
    }

    /// Half a minute of an iPad's Wi-Fi that carried 1 to 8 Mbps, as measured.
    /// Before, the PC took 16 seconds to get from 15 to 4 Mbps.
    #[test]
    fn a_network_that_breaks_down_gets_what_fits_within_a_second_and_a_half() {
        const CARRIED: [f64; 28] = [
            2.5, 3.9, 3.3, 6.7, 2.9, 1.0, 3.0, 2.9, 40.0, 40.0, 40.0, 6.7, 2.9, 6.9, 1.3, 2.6, 2.3,
            3.8, 40.0, 2.2, 3.1, 7.7, 4.8, 2.7, 4.2, 3.6, 2.8, 40.0,
        ];
        let rates = on_wifi(260, |second| match second as usize {
            during @ 10..38 => CARRIED[during - 10],
            _ => 40.0,
        });
        assert!(rates[..20].iter().all(|&bps| bps == 15_000_000));
        assert_eq!(rates[22], 4_000_000, "{:?}", &rates[20..26]);
        assert!(rates[22..76].iter().all(|&bps| bps <= 6_000_000));
        // Up again as slowly as ever, a step every 15 s.
        assert!(rates[76 + 28] <= 6_000_000);
        assert!(rates[76 + 60] <= 12_000_000);
        assert_eq!(rates.last(), Some(&15_000_000));
    }

    #[test]
    fn a_network_that_carries_a_little_less_loses_nothing() {
        let rates = on_wifi(60, |second| if second < 10.0 { 40.0 } else { 13.5 });
        let stepped = rates.iter().position(|&bps| bps < 15_000_000).unwrap();
        assert!((20..27).contains(&stepped), "{rates:?}");
        assert!(rates[stepped..50].iter().all(|&bps| bps >= 10_000_000));
    }

    #[test]
    fn a_network_that_carries_it_keeps_its_bitrate() {
        let all = |rates: Vec<u32>| rates.iter().all(|&bps| bps == 15_000_000);
        assert!(all(on_wifi(120, |_| 15.0)));
        assert!(all(on_wifi(120, |_| 16.5)));
        // An iPad's Wi-Fi rests for 70 ms every 10 s.
        for from in [0.0, 0.2, 0.46] {
            assert!(all(on_wifi(120, |second| {
                let rests = (from..from + 0.07).contains(&(second % 10.0));
                f64::from(u8::from(!rests)) * 40.0
            })));
        }
        // One hold that the queue has room for, wherever it falls between two
        // reports.
        for hold in [0.2, 0.3] {
            for tenth in 0..5 {
                let from = 15.0 + f64::from(tenth) / 10.0;
                assert!(all(on_wifi(120, |second| {
                    let holds = (from..from + hold).contains(&second);
                    f64::from(u8::from(!holds)) * 40.0
                })));
            }
        }
    }

    /// Hiccups as an iPad's Wi-Fi has them, with little or nothing arriving.
    #[test]
    fn after_a_hiccup_the_bitrate_is_soon_what_it_was() {
        for (limit, below) in [(15_000_000, 12_000_000), (50_000_000, 40_000_000)] {
            for hold in [0.5, 1.0, 2.0] {
                for (from, trickle) in [(130.0, 0.0), (130.2, 0.0), (130.0, 2.0)] {
                    // The second comes long after the first, the third soon.
                    let rates = on_wifi_up_to(limit, 600, |second| {
                        let holds = |from: f64| (from..from + hold).contains(&second);
                        if holds(from) || holds(from + 100.0) || holds(from + 120.0) {
                            trickle
                        } else {
                            100.0
                        }
                    });
                    let at = |second: f64| rates[(second * 2.0) as usize];
                    for from in [from, from + 100.0] {
                        let case = format!("{limit} {hold} {from} {trickle}");
                        assert_eq!(at(from - 1.0), limit, "{case}");
                        assert!(at(from + hold + 0.5) < below, "{case}");
                        assert_eq!(at(from + hold + 3.0), below, "{case}");
                        assert_eq!(at(from + hold + 16.9), limit, "{case}");
                    }
                    let soon = at(from + 120.0 + hold + 10.0);
                    assert!(soon < below, "{limit} {hold} {from} {trickle}: {soon}");
                }
            }
        }
    }

    /// Six seconds are no hiccup: the way back goes step by step.
    #[test]
    fn after_a_longer_trouble_the_bitrate_climbs_as_ever() {
        let rates = on_wifi(120, |second| match second {
            10.0..16.0 => 2.0,
            _ => 40.0,
        });
        let at = |second: usize| rates[second * 2];
        assert_eq!(at(15), 4_000_000);
        assert_eq!(at(16 + 13), 4_000_000);
        assert_eq!(at(16 + 20), 6_000_000);
    }

    #[test]
    fn a_network_that_stays_weak_is_not_tried_again_and_again() {
        for mbps in [5.0, 9.0, 11.0] {
            let rates = on_wifi(600, |second| if second < 10.0 { 40.0 } else { mbps });
            let fits = |bps: &u32| f64::from(*bps) < mbps * 1e6;
            // Once at most at first, and hardly ever more than it carries after.
            let changes = rates[20..50].windows(2).filter(|w| w[1] > w[0]).count();
            assert!(changes <= 1, "{mbps}: {:?}", &rates[20..50]);
            let too_much = rates[50..].iter().filter(|bps| !fits(bps)).count();
            assert!(too_much <= 80, "{mbps}: {too_much} of 550: {rates:?}");
        }
    }

    #[test]
    fn a_short_wait_says_nothing_about_a_loss_long_after() {
        let mut abr = AbrController::new(15_000_000, true);
        abr.datagrams_of(1200);
        let (t0, mut lost) = (Instant::now(), 0);
        for half in 1..=80 {
            let at = t0 + Duration::from_millis(500) * half;
            let waits = if half == 4 { 120 } else { 0 };
            abr.pictures_wait(Duration::from_millis(waits), at);
            lost += if half == 40 { 100 } else { 0 };
            abr.on_report(&report(half * 700, lost, 0), None, SENT, at);
            let usual = match half {
                ..40 => 15_000_000,
                40..70 => 10_000_000,
                _ => continue,
            };
            assert_eq!(abr.current_bps(), usual, "{half}");
        }
    }

    #[test]
    fn only_long_waits_in_two_reports_in_a_row_set_the_bitrate() {
        let run = |waits: &[(u32, u64)]| {
            let mut abr = AbrController::new(15_000_000, true);
            abr.datagrams_of(1200);
            let t0 = Instant::now();
            for (n, &(half, waits)) in (1u32..).zip(waits) {
                for _ in 0..700 {
                    abr.note_udp_fragment_sent(0, half, 0, 0, 1, Duration::ZERO);
                }
                let now = t0 + Duration::from_millis(500) * half;
                abr.pictures_wait(Duration::from_millis(waits), now);
                abr.on_report(&report(n * 300, 0, 0), None, SENT, now);
            }
            abr.current_bps()
        };
        // 300 datagrams of 1200 bytes in half a second are 5.8 Mbps.
        assert_eq!(run(&[(1, 0), (2, 200), (3, 400)]), 4_000_000);
        // Not long, one alone, one between, and none for five seconds.
        for waits in [
            &[(1, 0), (2, 60), (3, 95)][..],
            &[(1, 0), (2, 0), (3, 400)],
            &[(1, 0), (2, 200), (3, 0), (4, 400)],
            &[(1, 0), (2, 200), (12, 400)],
        ] {
            assert_eq!(run(waits), 15_000_000, "{waits:?}");
        }
    }

    #[test]
    fn a_queue_that_stays_costs_one_step() {
        let mut abr = AbrController::new(15_000_000, true);
        abr.datagrams_of(1200);
        let t0 = Instant::now();
        let mut rates = Vec::new();
        for half in 1..=60 {
            // It empties once less is sent.
            let stays = (4..).contains(&half) && abr.current_bps() == 15_000_000 && half < 20;
            let waits = if half % 2 == 0 { 55 } else { 160 };
            let at = t0 + Duration::from_millis(500) * half;
            abr.pictures_wait(Duration::from_millis(if stays { waits } else { 0 }), at);
            abr.on_report(&report(half * 700, 0, 0), None, SENT, at);
            rates.push(abr.current_bps());
        }
        // After three seconds of it, and up again after the usual time.
        assert!(rates[..9].iter().all(|&bps| bps == 15_000_000));
        assert!(rates[9..39].iter().all(|&bps| bps == 12_000_000));
        assert_eq!(rates.last(), Some(&15_000_000), "{rates:?}");
    }

    /// Pictures wait `waits(half)` ms whatever the PC sends: the bitrate after
    /// each of so many reports.
    fn whatever_is_sent(halves: u32, waits: impl Fn(u32) -> u64) -> Vec<u32> {
        let mut abr = AbrController::new(15_000_000, true);
        abr.datagrams_of(1200);
        let (t0, mut received) = (Instant::now(), 0);
        (1..=halves)
            .map(|half| {
                let now = t0 + Duration::from_millis(500) * half;
                for _ in 0..700 {
                    abr.note_udp_fragment_sent(0, half, 0, 0, 1, Duration::ZERO);
                }
                let waits = waits(half);
                // Hardly anything arrives during a hiccup.
                received += if waits >= 300 { 100 } else { 700 };
                abr.pictures_wait(Duration::from_millis(waits), now);
                abr.on_report(&report(received, 0, 0), None, SENT, now);
                abr.current_bps()
            })
            .collect()
    }

    /// Busy Wi-Fi or a VPN: a wait that varies, and that less from the PC
    /// doesn't shorten.
    #[test]
    fn a_queue_of_others_costs_one_step_now_and_then() {
        let random = |half: u32| u64::from(half.wrapping_mul(0x9E37_79B9) >> 16);
        // Never two reports in a row with much longer waits: see `fits`.
        for (shortest, longest, every) in [(60, 120, 1), (40, 90, 3), (45, 60, 1), (1, 120, 4)] {
            for calm in [false, true] {
                let rates = whatever_is_sent(1200, |half| match half {
                    ..20 => 0,
                    // Calm for 8 of 16 seconds.
                    half if calm && half % 32 >= 16 => 0,
                    half => shortest + random(half / every) % (longest - shortest),
                });
                let case = format!("{shortest}..{longest} {every} {calm}: {rates:?}");
                assert!(rates.iter().all(|&bps| bps >= 12_000_000), "{case}");
                let downs = rates.windows(2).filter(|w| w[1] < w[0]).count();
                assert!(downs <= 6, "{downs} {case}");
            }
        }
    }

    #[test]
    fn the_step_for_a_queue_of_others_is_given_back() {
        let rates = whatever_is_sent(60, |half| match half {
            ..20 => 0,
            half => 60 + u64::from(half % 4) * 15,
        });
        let below = rates.iter().filter(|&&bps| bps < 15_000_000).count();
        assert_eq!(below, 7, "{rates:?}");
        assert_eq!(rates.last(), Some(&15_000_000));
    }

    #[test]
    fn a_hiccup_in_a_queue_of_others_is_over_as_ever() {
        let rates = whatever_is_sent(300, |half| match half {
            ..20 => 0,
            30 => 400,
            31 => 900,
            half => 60 + u64::from(half % 7) * 15,
        });
        assert_eq!(rates[30], 4_000_000, "{rates:?}");
        // Five steps up, one every 15 s, and a moment before the first.
        assert!(rates[210..].iter().all(|&bps| bps == 15_000_000));
    }

    #[test]
    fn a_normal_wait_is_forgotten_after_a_calm_or_a_new_session() {
        for new_session in [false, true] {
            let mut abr = AbrController::new(15_000_000, true);
            let t0 = Instant::now();
            let mut waits = |half: u32, waits: u64| {
                let now = t0 + Duration::from_millis(500) * half;
                let own = abr.pictures_wait(Duration::from_millis(waits), now);
                abr.on_report(&report(half * 700, 0, 0), None, SENT, now);
                if half == 40 && new_session {
                    abr.new_session(None);
                }
                own.as_millis()
            };
            for half in 1..=40 {
                waits(half, 80);
            }
            let calm = if new_session { 1 } else { 60 };
            if !new_session {
                assert_eq!(waits(41, 90), 10, "80 are normal");
            }
            for half in 42..42 + calm {
                waits(half, 0);
            }
            assert_eq!(waits(42 + calm, 90), 90, "{new_session}");
        }
    }

    /// Less than the lowest bitrate: pictures wait longer and longer, and are
    /// lost once the queue is full.
    #[test]
    fn a_full_queue_is_never_taken_for_one_of_others() {
        // At once, and after it grew for a minute.
        for (limit, mbps) in [(15_000_000, 2.0), (15_000_000, 3.8), (4_000_000, 3.9)] {
            let mut abr = AbrController::new(limit, true);
            abr.datagrams_of(1200);
            let (t0, mut waits, mut received, mut lost) = (Instant::now(), 0.0f64, 0.0, 0.0);
            for half in 1..=240u32 {
                let now = t0 + Duration::from_millis(500) * half;
                let sent = f64::from(abr.current_bps()) / 19_200.0;
                for _ in 0..sent as u32 {
                    abr.note_udp_fragment_sent(0, half, 0, 0, 1, Duration::ZERO);
                }
                let through = mbps * 1e6 / 19_200.0;
                received += through;
                waits += (sent / through - 1.0) * 500.0;
                // Room for a second and a half.
                if waits > 1500.0 {
                    lost += (waits - 1500.0) / 500.0 * through;
                    waits = 1500.0;
                }
                let own = abr.pictures_wait(Duration::from_millis(waits as u64), now);
                assert_eq!(own.as_millis(), waits as u128, "{mbps} {half}");
                abr.on_report(&report(received as u32, lost as u32, 0), None, SENT, now);
            }
            assert_eq!(abr.current_bps(), 4_000_000, "{mbps}");
        }
    }

    /// A hiccup, and a new session right after it.
    #[test]
    fn a_new_session_forgets_a_hiccup() {
        let after = |new_session: bool| {
            let mut abr = AbrController::new(15_000_000, true);
            abr.datagrams_of(1200);
            let (t0, mut received) = (Instant::now(), 0);
            for half in 1..=16u32 {
                let now = t0 + Duration::from_millis(500) * half;
                for _ in 0..700 {
                    abr.note_udp_fragment_sent(0, half, 0, 0, 1, Duration::ZERO);
                }
                if half == 8 && new_session {
                    abr.new_session(None);
                    abr.datagrams_of(1200);
                }
                let waits = match half {
                    6 => 400,
                    7 => 900,
                    _ => 0,
                };
                received += if waits > 0 { 100 } else { 700 };
                abr.pictures_wait(Duration::from_millis(waits), now);
                abr.on_report(&report(received, 0, 0), None, SENT, now);
            }
            abr.current_bps()
        };
        assert_eq!(after(false), 12_000_000);
        assert_eq!(after(true), 4_000_000);
    }

    /// 97 % of what the PC sends: each try of the last step fails.
    #[test]
    fn a_step_that_keeps_ending_in_a_queue_is_tried_less_and_less_often() {
        let rates = on_wifi(1200, |second| if second < 10.0 { 40.0 } else { 14.55 });
        let ups: Vec<usize> = (1..rates.len())
            .filter(|&half| rates[half] > rates[half - 1])
            .collect();
        let apart: Vec<usize> = ups.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(apart.is_sorted() && ups.len() <= 8, "{ups:?} {apart:?}");
        assert!(rates[20..].iter().all(|&bps| bps >= 12_000_000));
        // Each time the queue costs one step after six seconds at most.
        let queues = rates[20..].iter().filter(|&&bps| bps > 12_000_000);
        assert!(queues.count() <= 12 * (ups.len() + 1), "{ups:?}");
    }

    /// A desktop where little moves: 0.4 of 15 Mbps go out.
    #[test]
    fn what_arrives_of_little_does_not_set_the_bitrate() {
        let mut abr = AbrController::new(15_000_000, true);
        abr.datagrams_of(1200);
        let (t0, mut received) = (Instant::now(), 0);
        for half in 1..=60u32 {
            let at = u64::from(half) * 500_000;
            for _ in 0..20 {
                abr.note_udp_fragment_sent(0, half, at, at, 1, Duration::ZERO);
            }
            let waits = match half {
                20 => 300,
                21 => 700,
                _ => 0,
            };
            received += if waits > 0 { 3 } else { 20 };
            let now = t0 + Duration::from_millis(500) * half;
            abr.pictures_wait(Duration::from_millis(waits), now);
            abr.on_report(&report(received, 0, 0), None, SENT, now);
            assert!(abr.current_bps() >= 12_000_000, "{half}");
        }
        assert_eq!(abr.current_bps(), 15_000_000);
    }
}
