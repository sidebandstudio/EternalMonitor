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

// A second-order Butterworth high-pass removes DC and handles desk vibration
// before either gain detector sees it. Keep the small difference terms in f64.
struct HighPass {
    b: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl HighPass {
    fn new() -> Self {
        let k = (std::f64::consts::PI * 75.0 / 44_100.0).tan();
        let q = std::f64::consts::SQRT_2 * k;
        let b = 1.0 / (1.0 + q + k * k);
        Self {
            b,
            a1: 2.0 * (k * k - 1.0) * b,
            a2: (1.0 - q + k * k) * b,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn filter(&mut self, sample: f32) -> f32 {
        let x = f64::from(sample) * self.b;
        let y = x + self.z1;
        self.z1 = self.z2 - 2.0 * x - self.a1 * y;
        self.z2 = x - self.a2 * y;
        y as f32
    }
}

pub(super) struct Dynamics {
    endpoint: f32,
    gain: f32,
    idle: u32,
    high_pass: HighPass,
    expansion: f32,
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
            high_pass: HighPass::new(),
            expansion: 0.5,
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

    /// The endpoint's factor, the gain and what the limiter leaves of a peak.
    pub(super) fn levels(&self) -> (f32, f32, f32) {
        (self.endpoint, self.gain * self.expansion, self.limiter)
    }

    pub(super) fn process_at(&mut self, frame: &mut [f32; SAMPLES], received: Instant) {
        // A stall also invalidates the two milliseconds held for the limiter
        // and what the filter still holds of the sound before it.
        if self
            .last
            .replace(received)
            .is_some_and(|last| received.duration_since(last) > MAX_AGE)
        {
            self.delayed.fill(0.0);
            self.high_pass = HighPass::new();
        }
        self.process(frame);
    }

    fn process(&mut self, frame: &mut [f32; SAMPLES]) {
        let mut raw = 0.0;
        let mut energy = 0.0;
        let mut changes = 0.0;
        let mut peak = 0.0_f32;
        let mut last = 0.0;
        for sample in &mut *frame {
            raw += *sample * *sample;
            *sample = self.high_pass.filter(*sample);
            energy += *sample * *sample;
            changes += (*sample - last) * (*sample - last);
            peak = peak.max(sample.abs());
            last = *sample;
        }
        // Flush the filter tail below any representable i16 input.
        if self.high_pass.z1.abs().max(self.high_pass.z2.abs()) < 1e-15 {
            self.high_pass.z1 = 0.0;
            self.high_pass.z2 = 0.0;
        }

        let mean = energy / SAMPLES as f32;
        let rms = mean.sqrt() * self.endpoint;
        // The Steam endpoint can add 30 dB to near-silence. Keep quiet
        // broadband hiss and sub-bass rumble from asking for more gain.
        // This is only a detector: consonants keep their full bandwidth.
        let hiss = mean < 0.008 * 0.008 && changes > energy;
        let rumble = energy < 0.08 * raw;
        let impulse = peak * peak > 100.0 * mean;
        let level = if hiss || rumble || impulse { 0.0 } else { rms };
        let mut previous = self.gain;
        let before = self.expansion;
        if level >= 0.015 {
            self.idle = 0;
            self.expansion = 1.0;
            let target = (TARGET / rms).min(MAX_BOOST);
            // Recover faster from loud speech than we raise a soft voice.
            let rate = if target < self.gain {
                0.40
            } else if self.gain < 1.0 {
                0.10
            } else {
                0.04
            };
            self.gain += rate * (target - self.gain);
        } else {
            // Hang on through weak endings, then expand quietly over a soft
            // knee. Never raise gain in a pause after a loud syllable.
            self.idle = self.idle.saturating_add(1);
            if self.idle > 10 {
                let knee = ((level - 0.005) / 0.010).clamp(0.0, 1.0);
                let target = 0.25 + 0.75 * knee * knee * (3.0 - 2.0 * knee);
                self.expansion += 0.10 * (target - self.expansion);
                self.gain -= 0.08 * (self.gain - 1.0).max(0.0);
            }
        }
        let mut audio = [0.0; SAMPLES + AHEAD];
        audio[..AHEAD].copy_from_slice(&self.delayed);
        // A loud new packet after soft speech can exceed the target by
        // tens of dB at a boosted endpoint. Use the existing lookahead to
        // ramp down *before* its first sample. Leave single-sample spikes
        // to the limiter so a click doesn't duck the next spoken words.
        if !impulse && rms * previous > 2.0 * TARGET {
            self.gain = self.gain.min(1.5 * TARGET / rms);
            let slope = (self.gain / previous - 1.0) / AHEAD as f32;
            for (i, x) in audio[..AHEAD].iter_mut().enumerate() {
                *x *= 1.0 + slope * (i + 1) as f32;
            }
            previous = self.gain;
        }
        let step = (self.gain - previous) / SAMPLES as f32;
        // Open over 2 ms for leading consonants, close across the full packet.
        let ramp = if self.expansion > before {
            AHEAD
        } else {
            SAMPLES
        };
        for (i, &s) in frame.iter().enumerate() {
            let mix = (i + 1).min(ramp) as f32 / ramp as f32;
            let envelope = before + mix * (self.expansion - before);
            audio[AHEAD + i] = s * envelope * (previous + (i + 1) as f32 * step);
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
        let mut quiet = tone(0.01);
        quiet.rotate_left(11);
        d.process(&mut quiet);
        assert_eq!(peak(&quiet[..AHEAD]), 0.0);
        assert!(quiet[AHEAD] > 0.004);
        let mut burst = [0.0; SAMPLES];
        burst[0] = -1.0;
        burst[SAMPLES - 1] = 0.999;
        d.process(&mut burst);
        assert!(burst[AHEAD - 1].abs() < 0.002);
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
    fn noise_after_loud_speech_stays_down_under_steam_boost() {
        for db in [0.0, 18.0, 30.0] {
            let mut d = Dynamics::new();
            d.set_endpoint(Some(db));
            let factor = d.endpoint;
            for _ in 0..150 {
                d.process(&mut tone(0.4 / factor));
            }
            let settled = d.gain;
            for _ in 0..200 {
                let mut frame = tone(0.005 / factor);
                d.process(&mut frame);
                assert!(d.gain <= settled + 0.0001);
            }
            assert!(d.levels().1 < settled * 0.26);
        }
    }

    #[test]
    fn boosted_hiss_is_not_mistaken_for_soft_speech() {
        let mut d = Dynamics::new();
        d.set_endpoint(Some(30.0));
        let mut rng = 19_u32;
        for _ in 0..200 {
            let mut frame = std::array::from_fn(|_| {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                rng as i32 as f32 / i32::MAX as f32 * 0.001732
            });
            d.process(&mut frame);
        }
        assert!(d.levels().1 < 0.26);
    }

    #[test]
    fn quick_level_changes_do_not_slam_the_limiter_or_bury_quiet_speech() {
        let mut d = Dynamics::new();
        d.set_endpoint(Some(30.0));
        let factor = d.endpoint;
        for _ in 0..200 {
            d.process(&mut tone(0.04 / factor));
        }
        for _ in 0..100 {
            let mut frame = tone(1.0);
            d.process(&mut frame);
            assert!(peak(&frame) * factor < 0.30);
        }
        for _ in 0..30 {
            d.process(&mut tone(0.04 / factor));
        }
        assert!(d.levels().1 > 1.5);
    }

    #[test]
    fn high_pass_removes_subbass_without_thinning_the_voice_band() {
        for (hz, min, max) in [
            (30.0, 0.14, 0.17),
            (120.0, 0.92, 0.95),
            (1000.0, 0.99, 1.01),
        ] {
            let mut hp = HighPass::new();
            let mut energy = 0.0;
            for i in 0..8820 {
                let x = (std::f32::consts::TAU * hz * i as f32 / 44100.).sin();
                let y = hp.filter(x);
                if i >= 4410 {
                    energy += y * y;
                }
            }
            assert!((min..max).contains(&(energy / 2205.).sqrt()));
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
