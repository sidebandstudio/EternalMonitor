//! Bounded playout for the optional Windows virtual microphone. Keep the
//! queue, speech processing and Stop independent of the platform driver.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod dynamics;
#[cfg(windows)]
mod portaudio;
#[cfg(windows)]
pub(crate) use portaudio::MicOutput;

const SAMPLES: usize = 441;
const PACKETS: usize = 16;
const CAPACITY: usize = PACKETS * SAMPLES;
/// Includes all time on the PC, even time waiting to open a virtual device.
pub(super) const MAX_AGE: Duration = Duration::from_millis(160);
const RATE: f64 = 44_100.0;

/// The iPad and the virtual device run at slightly different rates. When
/// the buffer drifts out of range, correct by one sample per 1024. Most
/// callbacks simply copy the original samples.
#[derive(Default)]
struct PlayoutClock {
    last: Option<(Instant, usize)>,
    measured: usize,
    minimum: Option<usize>,
    adjust: i32,
    remainder: usize,
}

impl PlayoutClock {
    // Measure just before an incoming burst. Account for the part of the
    // most recent callback that the device is still playing.
    fn note(&mut self, queued: usize, now: Instant) {
        if let Some((at, frames)) = self.last {
            let elapsed = (now.saturating_duration_since(at).as_secs_f64() * RATE) as usize;
            let pending = (frames + queued).saturating_sub(elapsed);
            self.minimum = Some(self.minimum.map_or(pending, |min| min.min(pending)));
        }
    }
    fn take(&mut self, available: usize, wanted: usize, now: Instant) -> usize {
        if available < wanted || wanted < 2 {
            *self = Self::default();
            return available.min(wanted);
        }
        self.last = Some((now, wanted));
        self.measured += wanted;
        if self.measured >= SAMPLES * 100 {
            // Keep at least one callback plus a few ms of jitter and
            // ordinarily between 20 and 40 ms of headroom.
            if let Some(low) = self.minimum.take() {
                self.adjust = if low < (wanted + SAMPLES / 3).max(2 * SAMPLES) {
                    -1
                } else if low > (wanted + SAMPLES * 2 / 3).max(4 * SAMPLES) {
                    1
                } else {
                    0
                };
            }
            self.measured = 0;
        }
        self.remainder += wanted;
        let correction = self.remainder / 1024;
        self.remainder %= 1024;
        match self.adjust {
            -1 => wanted - correction,
            1 => wanted + correction.min(available - wanted),
            _ => wanted,
        }
    }
}

struct Playout {
    clock: PlayoutClock,
    samples: [f32; CAPACITY],
    head: usize,
    len: usize,
    buffering_since: Option<Instant>,
    // The callback need not ask for a whole number of packets. Packet
    // boundaries stay aligned in the ring, even through a partial read.
    received: [Option<Instant>; PACKETS],
}

impl Playout {
    fn new() -> Self {
        Self {
            clock: PlayoutClock::default(),
            samples: [0.0; CAPACITY],
            head: 0,
            len: 0,
            buffering_since: None,
            received: [None; PACKETS],
        }
    }

    fn push(&mut self, frame: &[f32; SAMPLES], received: Instant) {
        self.expire(received);
        self.clock.note(self.len, received);
        if self.len == 0 {
            self.buffering_since = Some(received);
        }
        let excess = (self.len + SAMPLES).saturating_sub(CAPACITY);
        self.head = (self.head + excess) % CAPACITY;
        self.len -= excess;
        let tail = (self.head + self.len) % CAPACITY;
        debug_assert_eq!(tail % SAMPLES, 0);
        self.received[tail / SAMPLES] = Some(received);
        self.samples[tail..tail + SAMPLES].copy_from_slice(frame);
        self.len += SAMPLES;
    }

    fn expire(&mut self, now: Instant) {
        // Sparse arrivals during a stall must not keep old audio alive.
        // At most PACKETS iterations, no allocation on the audio thread.
        while self.len != 0
            && self.received[self.head / SAMPLES]
                .is_none_or(|at| now.saturating_duration_since(at) > MAX_AGE)
        {
            let skip = SAMPLES - self.head % SAMPLES;
            self.head = (self.head + skip) % CAPACITY;
            self.len -= skip;
        }
        if self.len == 0 {
            self.clock = PlayoutClock::default();
            self.buffering_since = None;
        }
    }

    fn render(&mut self, out: &mut [f32], now: Instant) -> bool {
        self.expire(now);
        // A single iPad audio tap can deliver ten frames together. Allow
        // scheduling jitter even when the first burst fills the queue.
        // With a large hardware buffer, defer only the leading samples.
        // Waiting a whole extra callback can overflow the next burst.
        let mut out = out;
        if let Some(since) = self.buffering_since {
            let buffer = Duration::from_secs_f64(out.len() as f64 / RATE);
            let wait = Duration::from_millis(40).max(buffer + Duration::from_millis(5));
            let delay = wait.saturating_sub(now.duration_since(since));
            let leading = (delay.as_secs_f64() * RATE).round() as usize;
            if leading >= out.len() || self.len < (4 * SAMPLES).max(out.len() - leading) {
                out.fill(0.0);
                return false;
            }
            out[..leading].fill(0.0);
            out = &mut out[leading..];
            self.buffering_since = None;
        }
        let count = self.clock.take(self.len, out.len(), now);
        if self.len >= out.len() && count != out.len() {
            // Spread the correction across the callback to avoid a click
            // from duplicating or skipping one sample.
            let step = (count - 1) as f32 / (out.len() - 1) as f32;
            for (i, value) in out.iter_mut().enumerate() {
                let at = (i as f32 * step).min((count - 1) as f32);
                let index = at as usize;
                let a = self.samples[(self.head + index) % CAPACITY];
                let b = self.samples[(self.head + index + 1) % CAPACITY];
                *value = a + (b - a) * (at - index as f32);
            }
        } else {
            let first = count.min(CAPACITY - self.head);
            out[..first].copy_from_slice(&self.samples[self.head..self.head + first]);
            out[first..count].copy_from_slice(&self.samples[..count - first]);
            out[count..].fill(0.0);
        }
        self.head = (self.head + count) % CAPACITY;
        self.len -= count;
        count != 0
    }
}

/// A new gate for every share. The receiver closes it immediately on Stop,
/// even if the output worker is stuck in a driver call. Never reopen a gate.
#[derive(Default)]
pub(crate) struct OutputGate {
    stopped: AtomicBool,
    rendered: AtomicBool,
    #[cfg(all(test, windows))]
    observation: ToneObservation,
}

/// Test-only measurements at the PortAudio callback, before the virtual
/// device's own processing. Never collect samples from a recording device.
#[cfg(all(test, windows))]
#[derive(Default)]
struct ToneObservation {
    loud: std::sync::atomic::AtomicUsize,
    after_stop: std::sync::atomic::AtomicUsize,
    nonzero_after_stop: std::sync::atomic::AtomicUsize,
    largest_callback: std::sync::atomic::AtomicUsize,
}

#[cfg(all(test, windows))]
impl ToneObservation {
    fn observe(&self, stopped: bool, samples: &[f32]) {
        self.largest_callback
            .fetch_max(samples.len(), Ordering::Relaxed);
        if stopped {
            self.after_stop.fetch_add(samples.len(), Ordering::Relaxed);
            let nonzero = samples.iter().filter(|&&s| s != 0.0).count();
            self.nonzero_after_stop
                .fetch_add(nonzero, Ordering::Relaxed);
        } else {
            let loud = samples.iter().filter(|s| s.abs() > 0.0001).count();
            self.loud.fetch_add(loud, Ordering::Relaxed);
        }
    }
}

impl OutputGate {
    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    pub(crate) fn progressed(&self) -> bool {
        self.rendered.swap(false, Ordering::Relaxed)
    }
}

struct OutputBuffer {
    // Only the callback touches playout. A producer preempted midway through
    // submitting a packet must not silence the speech already buffered.
    pending: Mutex<VecDeque<(Instant, [f32; SAMPLES])>>,
    ring: Mutex<Playout>,
    gate: Arc<OutputGate>,
}

impl OutputBuffer {
    fn new(gate: Arc<OutputGate>) -> Self {
        Self {
            pending: Mutex::new(VecDeque::with_capacity(PACKETS)),
            ring: Mutex::new(Playout::new()),
            gate,
        }
    }

    fn push(&self, frame: [f32; SAMPLES], received: Instant) -> Result<(), String> {
        let mut pending = self.pending.lock().map_err(|_| "Mic buffer unavailable")?;
        if pending.len() == PACKETS {
            pending.pop_front();
        }
        pending.push_back((received, frame));
        Ok(())
    }

    fn render(&self, samples: &mut [f32], now: Instant) {
        // The callback never waits on the producer or a driver. Check the
        // gate after copying too, so a concurrent Stop discards this buffer.
        if !self.gate.stopped.load(Ordering::Acquire) {
            if let Ok(mut queue) = self.ring.try_lock() {
                // Bounded and preallocated. If the writer is busy, leave
                // these packets for next time and play what we already have.
                if let Ok(mut pending) = self.pending.try_lock() {
                    for (received, frame) in pending.drain(..) {
                        queue.push(&frame, received);
                    }
                }
                let played = queue.render(samples, now);
                if !self.gate.stopped.load(Ordering::Acquire) {
                    if played {
                        self.gate.rendered.store(true, Ordering::Relaxed);
                    }
                    return;
                }
            }
        }
        samples.fill(0.0);
    }
}

/// Which part of setup the user can fix, kept separate from driver logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Problem {
    Driver,
    Playback,
    Recording,
}

pub(crate) type CheckResult = Result<bool, (Problem, String)>;

fn is_steam_output(name: &str) -> bool {
    name.ends_with("(Steam Streaming Microphone Wave)")
        || name.ends_with("(Steam Streaming Microphone)")
        || name == "Steam Streaming Microphone Wave"
        || name == "Steam Streaming Microphone"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_silences_even_a_callback_whose_worker_cannot_close_the_driver() {
        let gate = Arc::new(OutputGate::default());
        let buffer = OutputBuffer::new(gate.clone());
        let now = Instant::now();
        for _ in 0..10 {
            buffer.push([0.3; SAMPLES], now).unwrap();
        }
        let mut out = [0.; SAMPLES];
        let later = now + Duration::from_millis(40);
        buffer.render(&mut out, later);
        assert!(gate.progressed());
        assert!(out.iter().all(|&value| value == 0.3));
        gate.stop();
        buffer.render(&mut out, later);
        assert_eq!(out, [0.; SAMPLES]);
        assert!(!gate.progressed());
        assert_ne!(
            buffer.ring.lock().unwrap().len,
            0,
            "the worker has not cleaned up yet"
        );
    }

    #[test]
    fn a_busy_packet_writer_cannot_silence_the_next_buffered_callback() {
        let gate = Arc::new(OutputGate::default());
        let buffer = OutputBuffer::new(gate.clone());
        let now = Instant::now();
        for _ in 0..10 {
            buffer.push([0.25; SAMPLES], now).unwrap();
        }
        let mut out = [0.; 3 * SAMPLES];
        buffer.render(&mut out, now + Duration::from_millis(40));
        assert_eq!(out, [0.25; 3 * SAMPLES]);
        assert!(gate.progressed());
        let _writer = buffer.pending.lock().unwrap();
        buffer.render(&mut out, now + Duration::from_millis(70));
        assert_eq!(out, [0.25; 3 * SAMPLES]);
        assert!(gate.progressed());
        gate.stop();
        buffer.render(&mut out, now + Duration::from_millis(100));
        assert_eq!(out, [0.; 3 * SAMPLES]);
        assert!(!gate.progressed());
    }

    #[test]
    fn pending_audio_is_bounded_and_keeps_its_original_age() {
        let gate = Arc::new(OutputGate::default());
        let buffer = OutputBuffer::new(gate.clone());
        let now = Instant::now();
        for n in 1..=PACKETS + 3 {
            buffer.push([n as f32; SAMPLES], now).unwrap();
        }
        {
            let pending = buffer.pending.lock().unwrap();
            assert_eq!(pending.len(), PACKETS);
            assert_eq!(pending.front().unwrap().1[0], 4.);
        }
        let mut out = [1.; SAMPLES];
        buffer.render(&mut out, now + MAX_AGE + Duration::from_millis(1));
        assert_eq!(out, [0.; SAMPLES]);
        assert!(!gate.progressed());
    }

    #[test]
    fn an_audio_callback_does_not_play_a_stale_backlog() {
        let mut q = Playout::new();
        let now = Instant::now();
        for _ in 0..10 {
            q.push(&[0.3; SAMPLES], now);
        }
        let mut out = [1.; SAMPLES];
        assert!(!q.render(&mut out, now + Duration::from_secs(1)));
        assert_eq!(out, [0.; SAMPLES]);
        assert_eq!(q.len, 0);
    }

    #[test]
    fn new_input_does_not_refresh_an_old_backlog_after_a_stall() {
        let mut q = Playout::new();
        let now = Instant::now();
        for _ in 0..8 {
            q.push(&[0.8; SAMPLES], now);
        }
        let later = now + Duration::from_secs(2);
        for _ in 0..5 {
            q.push(&[0.1; SAMPLES], later);
        }
        let mut out = [1.; SAMPLES];
        assert!(!q.render(&mut out, later));
        assert_eq!(out, [0.; SAMPLES]);
        assert!(q.render(&mut out, later + Duration::from_millis(40)));
        assert_eq!(out, [0.1; SAMPLES]);
    }

    #[test]
    fn stale_audio_expires_even_with_trickling_packets_and_a_partial_read() {
        let mut q = Playout::new();
        let start = Instant::now();
        for _ in 0..6 {
            q.push(&[0.8; SAMPLES], start);
        }
        let mut first = [1.; 157];
        assert!(q.render(&mut first, start + Duration::from_millis(40)));
        assert_eq!(first, [0.8; 157]);
        for millis in [85, 150, 175] {
            q.push(&[0.1; SAMPLES], start + Duration::from_millis(millis));
        }
        let mut next = [1.; 3 * SAMPLES + 73];
        assert!(q.render(&mut next, start + Duration::from_millis(200)));
        assert_eq!(next[..3 * SAMPLES], [0.1; 3 * SAMPLES]);
        assert_eq!(next[3 * SAMPLES..], [0.; 73]);
    }

    #[test]
    fn steady_speech_stays_continuous_when_audio_clocks_run_apart() {
        // Three minutes in virtual time, enough for a 72 ms mismatch in
        // either direction. Ten packets arrive together every 100 ms.
        // Also exercise the three-packet callback of the Steam device.
        for (period_us, packets) in [(9_996, 1), (10_004, 1), (29_988, 3), (30_012, 3)] {
            let buffer = OutputBuffer::new(Arc::new(OutputGate::default()));
            let start = Instant::now();
            let mut packet_us = 0;
            let mut out = vec![0.; SAMPLES * packets];
            for tick in 0..18_000 / packets as u64 {
                let us = tick * period_us;
                if us >= packet_us {
                    let at = start + Duration::from_micros(packet_us);
                    for _ in 0..10 {
                        buffer.push([0.125; SAMPLES], at).unwrap();
                    }
                    packet_us += 100_000;
                }
                buffer.render(&mut out, start + Duration::from_micros(us));
                if us >= 40_000 {
                    assert!(
                        out.iter().all(|&x| x == 0.125),
                        "{period_us} us at tick {tick}"
                    );
                }
            }
            assert!(buffer.ring.lock().unwrap().len < 15 * SAMPLES);
        }
    }

    #[test]
    fn no_speaker_fallback() {
        assert!(is_steam_output(
            "Speakers (Steam Streaming Microphone Wave)"
        ));
        assert!(!is_steam_output("Speakers (Steam Streaming Speakers Wave)"));
        assert!(!is_steam_output("Speakers (Realtek Audio)"));
        assert!(!is_steam_output("Steam Streaming Microphone Monitor"));
    }

    #[test]
    fn jitter_and_wrap() {
        let mut q = Playout::new();
        let mut out = [0.; SAMPLES];
        let t = Instant::now();
        for tick in 0..34 {
            let now = t + Duration::from_millis(10 * tick);
            if matches!(tick, 0 | 12 | 20) {
                for i in 1..=10 {
                    q.push(&[(tick / 10 * 10 + i) as f32; SAMPLES], now);
                }
            }
            q.render(&mut out, now);
            assert!(out.iter().all(|x| *x == tick.saturating_sub(3) as f32));
        }
    }

    #[test]
    fn shed_old_samples_and_rebuffer_after_gap() {
        let t = Instant::now();
        let later = t + Duration::from_millis(50);
        let mut q = Playout::new();
        for i in 1..=20 {
            q.push(&[i as f32; SAMPLES], t);
        }
        let mut first = [0.; 17];
        q.render(&mut first, later);
        assert_eq!(first, [5.; 17]);
        let mut rest = [0.; CAPACITY];
        q.render(&mut rest, later);
        assert_eq!(rest[CAPACITY - 18], 20.);
        assert_eq!(rest[CAPACITY - 17], 0.);
        q.push(&[0.5; SAMPLES], later);
        q.render(&mut first, later);
        assert_eq!(first, [0.; 17]);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "writes a 997 Hz test signal only to the Steam virtual microphone"]
    fn virtual_tone() {
        assert!(
            MicOutput::check().unwrap(),
            "both Steam endpoints must be present"
        );
        let gate = Arc::new(OutputGate::default());
        let mut sink = MicOutput::open(gate.clone()).unwrap();
        assert!(sink.push(&[0; 2], Instant::now()).is_err());
        let start = Instant::now();
        for i in 0..135 {
            let mut frame = [0; SAMPLES * 2];
            if i >= 35 {
                for (n, dest) in frame.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let phase = (i * SAMPLES + n) as f64 * std::f64::consts::TAU * 997.0 / RATE;
                    dest.copy_from_slice(&((phase.sin() * 1600.) as i16).to_le_bytes());
                }
            }
            sink.push(&frame, Instant::now()).unwrap();
            let target = start + Duration::from_millis(10 * (i as u64 + 1));
            std::thread::sleep(target.saturating_duration_since(Instant::now()));
        }
        assert!(
            gate.progressed(),
            "the hardware callback never pulled a packet"
        );
        // Stop during the tone, with audio still queued. Leave the actual
        // stream open to verify that subsequent callbacks return silence.
        gate.stop();
        std::thread::sleep(Duration::from_millis(550));
        let seen = &gate.observation;
        let signal = seen.loud.load(Ordering::Relaxed);
        let after = seen.after_stop.load(Ordering::Relaxed);
        let unexpected = seen.nonzero_after_stop.load(Ordering::Relaxed);
        let largest = seen.largest_callback.load(Ordering::Relaxed);
        eprintln!("Steam callback: {signal} signal samples, {after} after Stop ({unexpected} nonzero), up to {largest} frames per call");
        assert!(signal > SAMPLES * 60, "tone did not reach the callback");
        assert!(after > SAMPLES * 10, "no callback after Stop");
        assert_eq!(unexpected, 0);
    }
}
