//! Mono speech at 44.1 kHz. The capture endpoint applies its own gain
//! *after* the WDM-KS sink. Estimate the level there, without changing the
//! system volume or turning up a device the listener has turned down.
use super::{MAX_AGE, SAMPLES};
use std::time::Instant;

const AHEAD: usize = 88; // 2 ms at 44.1 kHz
const CEILING: f32 = 0.794_328; // -2 dBFS sample peak
const TARGET: f32 = 0.10; // -20 dBFS active speech RMS
const MAX_BOOST: f32 = 2.0;
const MAX_STEAM_DB: f32 = 30.0;

pub(super) struct Dynamics {
    endpoint: f32,
    gain: f32,
    idle: u32,
    delayed: [f32; AHEAD],
    last: Option<Instant>,
    limiter: f32,
}

impl Dynamics {
    pub(super) fn new() -> Self {
        Self {
            endpoint: 1.0,
            gain: 1.0,
            idle: 0,
            delayed: [0.0; AHEAD],
            last: None,
            limiter: 1.0,
        }
    }

    pub(super) fn set_endpoint(&mut self, db: Option<f32>) {
        // Reserve the driver's maximum boost until a read succeeds.
        let db = db.filter(|v| v.is_finite()).unwrap_or(MAX_STEAM_DB);
        self.endpoint = 10.0_f32.powf(db.clamp(0.0, MAX_STEAM_DB) / 20.0);
    }

    pub(super) fn process_at(&mut self, frame: &mut [f32; SAMPLES], received: Instant) {
        // A stall also invalidates the two milliseconds held for the limiter.
        if self
            .last
            .replace(received)
            .is_some_and(|last| received.duration_since(last) > MAX_AGE)
        {
            self.delayed.fill(0.0);
        }
        self.process(frame);
    }

    fn process(&mut self, frame: &mut [f32; SAMPLES]) {
        let power = frame.iter().map(|s| s * s).sum::<f32>() / SAMPLES as f32;
        let rms = power.sqrt() * self.endpoint;
        let previous = self.gain;
        if rms >= 0.015 {
            self.idle = 0;
            let target = (TARGET / rms).min(MAX_BOOST);
            // React quickly to loud syllables, ride up slowly on soft ones.
            let rate = if target < self.gain { 0.22 } else { 0.012 };
            self.gain += rate * (target - self.gain);
        } else {
            // Hold through short pauses, then drift back to unity rather
            // than tracking the noise floor up to maximum gain.
            self.idle = self.idle.saturating_add(1);
            if self.idle > 25 {
                self.gain += 0.04 * (1.0 - self.gain);
            }
        }
        let mut audio = [0.0; SAMPLES + AHEAD];
        audio[..AHEAD].copy_from_slice(&self.delayed);
        let step = (self.gain - previous) / SAMPLES as f32;
        for (i, &s) in frame.iter().enumerate() {
            audio[AHEAD + i] = s * (previous + (i + 1) as f32 * step);
        }
        self.delayed.copy_from_slice(&audio[SAMPLES..]);

        // Work backwards to start the attack before a peak, even when
        // that peak is the very first sample of the next packet.
        let ceiling = CEILING / self.endpoint;
        let mut bound = 1.0_f32;
        for (i, &sample) in audio.iter().enumerate().rev() {
            let limit = ceiling / sample.abs().max(ceiling);
            bound = (bound + 1.0 / AHEAD as f32).min(limit);
            if i < SAMPLES {
                frame[i] = bound;
            }
        }
        // Release over ~100 ms to avoid modulating individual wave cycles.
        for (limit, sample) in frame.iter_mut().zip(audio) {
            self.limiter = (self.limiter + 0.000_227 * (1.0 - self.limiter)).min(*limit);
            *limit = sample * self.limiter;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(level: f32) -> [f32; SAMPLES] {
        std::array::from_fn(|i| {
            let phase = i as f32 * std::f32::consts::TAU * 10.0 / SAMPLES as f32;
            level * phase.sin()
        })
    }

    fn peak(frame: &[f32]) -> f32 {
        frame.iter().map(|s| s.abs()).fold(0.0, f32::max)
    }

    #[test]
    fn quiet_speech_gets_a_bounded_lift_but_room_noise_does_not() {
        let mut d = Dynamics::new();
        for _ in 0..400 {
            let mut frame = tone(0.005);
            d.process(&mut frame);
            assert!(peak(&frame) <= 0.005);
        }
        for _ in 0..400 {
            let mut frame = tone(0.04);
            d.process(&mut frame);
            assert!(peak(&frame) <= 0.081);
        }
        assert!(d.gain > 1.95);
        for _ in 0..200 {
            d.process(&mut [0.0; SAMPLES]);
        }
        assert!((d.gain - 1.0).abs() < 0.002);
        let mut silence = [0.0; SAMPLES];
        d.process(&mut silence);
        assert_eq!(silence, [0.0; SAMPLES]);
    }

    #[test]
    fn a_gap_also_expires_the_limiter_lookahead() {
        let mut d = Dynamics::new();
        let start = Instant::now();
        d.process_at(&mut [0.5; SAMPLES], start);
        let mut silence = [0.; SAMPLES];
        d.process_at(&mut silence, start + MAX_AGE * 2);
        assert_eq!(silence, [0.; SAMPLES]);
    }

    #[test]
    fn limiter_looks_across_packets_and_delays_only_two_ms() {
        let mut d = Dynamics::new();
        d.set_endpoint(Some(17.64));
        let mut quiet = [0.001; SAMPLES];
        d.process(&mut quiet);
        assert_eq!(peak(&quiet[..AHEAD]), 0.0);
        assert_eq!(quiet[AHEAD], 0.001);
        let mut burst = [0.0; SAMPLES];
        burst[0] = -1.0;
        burst[SAMPLES - 1] = 0.999;
        d.process(&mut burst);
        assert!(burst[AHEAD - 1] < burst[0] / 4.0);
        assert!(burst[AHEAD] < 0.0);
        assert!(peak(&burst) * d.endpoint <= CEILING + 1e-6);
        let mut next = [0.0; SAMPLES];
        d.process(&mut next);
        assert!(next[AHEAD - 1] > 0.0);
        assert!(peak(&next) * d.endpoint <= CEILING + 1e-6);
    }

    #[test]
    fn sudden_full_scale_after_quiet_speech_is_bounded_at_the_endpoint() {
        for db in [Some(0.0), Some(17.64351), Some(30.0), None, Some(f32::NAN)] {
            let mut d = Dynamics::new();
            d.set_endpoint(db);
            let factor = 10.0_f32.powf(db.filter(|x| x.is_finite()).unwrap_or(30.0) / 20.0);
            for _ in 0..250 {
                d.process(&mut tone(0.04 / factor));
            }
            assert!(d.gain > 1.9);
            for n in 0..100 {
                let mut frame = tone(1.0);
                d.process(&mut frame);
                assert!(frame
                    .iter()
                    .all(|s| s.is_finite() && s.abs() * factor <= CEILING + 1e-6));
                if n == 99 {
                    let rms =
                        (frame.iter().map(|s| s * s).sum::<f32>() / SAMPLES as f32).sqrt() * factor;
                    assert!((rms - TARGET).abs() < 0.002, "RMS {rms} for {db:?}");
                }
            }
        }
    }

    #[test]
    fn updated_boost_applies_to_pending_samples_and_negative_db_stays_attenuated() {
        let mut d = Dynamics::new();
        d.set_endpoint(Some(-12.0));
        assert_eq!(d.endpoint, 1.0);
        let mut input = [0.0; SAMPLES];
        input[SAMPLES - 1] = 1.0;
        d.process(&mut input);
        d.set_endpoint(Some(30.0));
        let mut next = [0.0; SAMPLES];
        d.process(&mut next);
        assert!(next[AHEAD - 1] > 0.0 && peak(&next) * d.endpoint <= CEILING + 1e-6);
    }
}
