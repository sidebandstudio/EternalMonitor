//! Windows virtual microphone sink. Keep the x64 PortAudio DLL beside the
//! executable. Never use the default output, even if Steam is unavailable.
use std::ffi::{c_char, c_void, CStr};
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::audio::wasapi::CaptureLevel;
mod dynamics;
use dynamics::Dynamics;

const DLL: &str = "libportaudio64bit.dll";
const SAMPLES: usize = 441;
const CAPACITY: usize = 16 * SAMPLES;
const RATE: f64 = 44_100.0;
const PA_FLOAT32: u32 = 1;
const PA_WDMKS: i32 = 11;

struct Playout {
    samples: [f32; CAPACITY],
    head: usize,
    len: usize,
    buffering_since: Option<Instant>,
    playing: bool,
    reserve_ms: u64,
    stable_samples: usize,
    burst: bool,
    last_sample: f32,
    discontinuity: bool,
}

impl Playout {
    fn new() -> Self {
        Self {
            samples: [0.0; CAPACITY],
            head: 0,
            len: 0,
            buffering_since: None,
            playing: false,
            reserve_ms: 15,
            stable_samples: 0,
            burst: false,
            last_sample: 0.0,
            discontinuity: false,
        }
    }

    fn push(&mut self, frame: &[f32; SAMPLES], now: Instant) {
        if !self.playing && self.len == 0 {
            self.buffering_since = Some(now);
        }
        let excess = (self.len + SAMPLES).saturating_sub(CAPACITY);
        self.discontinuity |= excess != 0 && self.playing;
        self.head = (self.head + excess) % CAPACITY;
        self.len -= excess;
        let tail = (self.head + self.len) % CAPACITY;
        let first = SAMPLES.min(CAPACITY - tail);
        self.samples[tail..tail + first].copy_from_slice(&frame[..first]);
        self.samples[..SAMPLES - first].copy_from_slice(&frame[first..]);
        self.len += SAMPLES;
    }

    fn render(&mut self, out: &mut [f32], now: Instant) {
        // A fully consumed callback is normal. Only re-prime when the
        // driver actually asks for samples that have not arrived yet.
        if !self.playing {
            let Some(since) = self.buffering_since else {
                out.fill(0.0);
                return;
            };
            let elapsed = now.saturating_duration_since(since);
            // Older iPad clients deliver 100 ms in one tap. Keep their
            // original jitter margin without delaying paced 10 ms packets.
            if self.len >= 8 * SAMPLES {
                self.burst = true;
            }
            let delay = if self.burst { 35 } else { self.reserve_ms };
            let min_fill = out.len().clamp(2 * SAMPLES, CAPACITY);
            if self.len < min_fill || elapsed < Duration::from_millis(delay) {
                out.fill(0.0);
                return;
            }
            self.buffering_since = None;
            self.playing = true;
        }
        if !self.burst && self.len > out.len() + 6 * SAMPLES {
            // A stalled worker can deliver a backlog at once. Bound the
            // age of speech instead of carrying the stall into the call.
            let excess = self.len - (out.len() + 4 * SAMPLES);
            self.head = (self.head + excess) % CAPACITY;
            self.len -= excess;
            self.discontinuity = true;
        }
        let count = self.len.min(out.len());
        let first = count.min(CAPACITY - self.head);
        out[..first].copy_from_slice(&self.samples[self.head..self.head + first]);
        out[first..count].copy_from_slice(&self.samples[..count - first]);
        out[count..].fill(0.0);
        // Smooth only known gaps and cuts, never ordinary packet boundaries.
        // Blend at most 1 ms of samples in place, without adding a queue.
        if self.discontinuity && count > 0 {
            Self::blend(self.last_sample, &mut out[..count]);
        }
        self.discontinuity = count < out.len();
        if self.discontinuity {
            let last = out[..count].last().copied().unwrap_or(self.last_sample);
            Self::blend(last, &mut out[count..]);
        }
        self.last_sample = out.last().copied().unwrap_or(self.last_sample);
        self.head = (self.head + count) % CAPACITY;
        self.len -= count;
        if count < out.len() {
            self.playing = false;
            self.stable_samples = 0;
            self.reserve_ms = (self.reserve_ms + 10).min(45);
            self.burst = false;
        } else {
            self.stable_samples += count;
            if self.stable_samples >= 500 * SAMPLES {
                self.reserve_ms = self.reserve_ms.saturating_sub(10).max(15);
                self.stable_samples = 0;
            }
        }
    }

    fn blend(from: f32, samples: &mut [f32]) {
        let n = samples.len().min(44);
        for (i, sample) in samples[..n].iter_mut().enumerate() {
            let weight = (i + 1) as f32 / n as f32;
            *sample = from * (1.0 - weight) + *sample * weight;
        }
    }
}

type Handle = *mut c_void;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: Handle, flags: u32) -> Handle;
    fn FreeLibrary(module: Handle) -> i32;
    fn GetProcAddress(module: Handle, name: *const c_char) -> Handle;
}

struct Library(Handle);

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: owns one reference returned by LoadLibraryExW.
        unsafe { FreeLibrary(self.0) };
    }
}

// PortAudio v19. On Windows, C unsigned long is 32 bits even on x64.
// For the device and host descriptors we read only these immutable prefixes.
#[repr(C)]
struct DeviceInfo {
    version: i32,
    name: *const c_char,
    api: i32,
    inputs: i32,
    outputs: i32,
}

#[repr(C)]
struct HostInfo {
    version: i32,
    kind: i32,
}

#[repr(C)]
struct StreamParameters {
    device: i32,
    channels: i32,
    format: u32,
    latency: f64,
    extra: Handle,
}

type Callback = unsafe extern "C" fn(*const c_void, Handle, u32, *const c_void, u32, Handle) -> i32;
type Open = unsafe extern "C" fn(
    *mut Handle,
    *const StreamParameters,
    *const StreamParameters,
    f64,
    u32,
    u32,
    Callback,
    Handle,
) -> i32;
type Operation = unsafe extern "C" fn(Handle) -> i32;
type Global = unsafe extern "C" fn() -> i32;

pub(crate) struct PortAudio {
    _library: Library,
    terminate: Global,
    count: Global,
    device: unsafe extern "C" fn(i32) -> *const DeviceInfo,
    host: unsafe extern "C" fn(i32) -> *const HostInfo,
    error: unsafe extern "C" fn(i32) -> *const c_char,
    open: Open,
    start: Operation,
    active: Operation,
    abort: Operation,
    close: Operation,
}

impl PortAudio {
    fn load() -> Result<Self, String> {
        let path = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name(DLL);
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: absolute, nul-terminated path. Search for dependencies only
        // beside the DLL and in System32, never in the current directory.
        let module = unsafe { LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), 0x100 | 0x800) };
        if module.is_null() {
            return Err(format!(
                "Cannot load {DLL}: {}",
                std::io::Error::last_os_error()
            ));
        }
        let library = Library(module);
        macro_rules! load {
            ($symbol:ident, $ty:ty) => {{
                let name = concat!(stringify!($symbol), "\0");
                // SAFETY: library stays loaded for the lifetime of PortAudio;
                // each signature matches the named export in portaudio.h.
                let addr = unsafe { GetProcAddress(module, name.as_ptr().cast()) };
                if addr.is_null() {
                    return Err(format!("{DLL} missing {}", stringify!($symbol)));
                }
                unsafe { std::mem::transmute::<Handle, $ty>(addr) }
            }};
        }
        let init = load!(Pa_Initialize, Global);
        let api = Self {
            _library: library,
            terminate: load!(Pa_Terminate, Global),
            count: load!(Pa_GetDeviceCount, Global),
            device: load!(
                Pa_GetDeviceInfo,
                unsafe extern "C" fn(i32) -> *const DeviceInfo
            ),
            host: load!(
                Pa_GetHostApiInfo,
                unsafe extern "C" fn(i32) -> *const HostInfo
            ),
            error: load!(Pa_GetErrorText, unsafe extern "C" fn(i32) -> *const c_char),
            open: load!(Pa_OpenStream, Open),
            start: load!(Pa_StartStream, Operation),
            active: load!(Pa_IsStreamActive, Operation),
            abort: load!(Pa_AbortStream, Operation),
            close: load!(Pa_CloseStream, Operation),
        };
        // Call Pa_Terminate only after successful initialization.
        let result = unsafe { init() };
        if result < 0 {
            return Err(api.error_message(result));
        }
        Ok(api)
    }

    fn error_message(&self, code: i32) -> String {
        // SAFETY: PortAudio returns a static C string for an error code.
        let message = unsafe { (self.error)(code) };
        if message.is_null() {
            return format!("PortAudio error {code}");
        }
        format!(
            "PortAudio {code}: {}",
            unsafe { CStr::from_ptr(message) }.to_string_lossy()
        )
    }

    pub(crate) fn is_steam_output(name: &str) -> bool {
        name.ends_with("(Steam Streaming Microphone Wave)")
            || name.ends_with("(Steam Streaming Microphone)")
            || name == "Steam Streaming Microphone Wave"
            || name == "Steam Streaming Microphone"
    }

    fn endpoint(&self) -> Result<i32, String> {
        // SAFETY: PortAudio owns these descriptors until Pa_Terminate.
        unsafe {
            let count = (self.count)();
            if count < 0 {
                return Err(self.error_message(count));
            }
            for index in 0..count {
                let Some(device) = (self.device)(index).as_ref() else {
                    continue;
                };
                let Some(api) = (self.host)(device.api).as_ref() else {
                    continue;
                };
                if device.outputs < 1 || api.kind != PA_WDMKS || device.name.is_null() {
                    continue;
                }
                let name = CStr::from_ptr(device.name).to_string_lossy();
                if Self::is_steam_output(&name) {
                    return Ok(index);
                }
            }
        }
        Err("Steam Streaming Microphone (WDM-KS) output unavailable".into())
    }
}

unsafe extern "C" fn output(
    _: *const c_void,
    buffer: Handle,
    frames: u32,
    _: *const c_void,
    _: u32,
    context: Handle,
) -> i32 {
    if buffer.is_null() || context.is_null() {
        return 2; // paAbort
    }
    // SAFETY: Pa_OpenStream requested interleaved mono float32. MicOutput
    // holds the Arc alive until Pa_CloseStream has stopped all callbacks.
    let samples = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<f32>(), frames as usize) };
    let ring = unsafe { &*context.cast::<Mutex<Playout>>() };
    if let Ok(mut queue) = ring.try_lock() {
        queue.render(samples, Instant::now());
    } else {
        // Never wait for a producer in the audio callback.
        samples.fill(0.0);
    }
    0 // paContinue
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Meter {
    pub peak: f32,
    pub gain: f32,
    pub limiter: f32,
    pub endpoint_db: Option<f32>,
}

pub(crate) struct MicOutput {
    pub meter: Meter,
    api: PortAudio,
    stream: Handle,
    ring: Arc<Mutex<Playout>>,
    level: Option<CaptureLevel>,
    next_check: Instant,
    dynamics: Dynamics,
    _exclusive: MutexGuard<'static, ()>,
}

impl MicOutput {
    /// Only installations with the optional runtime advertise this extension.
    pub(crate) fn installed() -> bool {
        static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *INSTALLED.get_or_init(|| {
            std::env::current_exe().is_ok_and(|exe| exe.with_file_name(DLL).is_file())
        })
    }

    pub(crate) fn open() -> Result<Self, String> {
        // PortAudio startup/teardown must not overlap on different workers.
        static EXCLUSIVE: Mutex<()> = Mutex::new(());
        let exclusive = EXCLUSIVE
            .try_lock()
            .map_err(|_| "Microphone already in use")?;
        let mut output = Self {
            api: PortAudio::load()?,
            stream: ptr::null_mut(),
            ring: Arc::new(Mutex::new(Playout::new())),
            level: None,
            next_check: Instant::now(),
            dynamics: Dynamics::new(),
            meter: Meter::default(),
            _exclusive: exclusive,
        };
        let mut params = StreamParameters {
            device: output.api.endpoint()?,
            channels: 1,
            format: PA_FLOAT32,
            latency: 0.015,
            extra: ptr::null_mut(),
        };
        // Some WDM-KS drivers require the previous, larger buffer.
        loop {
            let mut stream = ptr::null_mut();
            // SAFETY: the callback context lives in the Arc until close.
            let mut result = unsafe {
                (output.api.open)(
                    &mut stream,
                    ptr::null(),
                    &params,
                    RATE,
                    0,
                    0,
                    self::output,
                    Arc::as_ptr(&output.ring).cast_mut().cast(),
                )
            };
            if result >= 0 {
                result = unsafe { (output.api.start)(stream) };
                if result >= 0 {
                    output.stream = stream;
                    break;
                }
                unsafe {
                    (output.api.close)(stream);
                }
            }
            if params.latency >= 0.030 {
                return Err(output.api.error_message(result));
            }
            params.latency = 0.030;
        }
        Ok(output)
    }

    pub(crate) fn push(&mut self, pcm: &[u8]) -> Result<(), String> {
        if pcm.len() != 2 * SAMPLES {
            return Err("Expected 441 mono i16 samples".into());
        }
        // SAFETY: only open() can construct Self with a live stream.
        let active = unsafe { (self.api.active)(self.stream) };
        if active < 0 {
            return Err(self.api.error_message(active));
        }
        if active == 0 {
            return Err("Steam Streaming Microphone stopped".into());
        }
        let mut frame = [0.0; SAMPLES];
        for (value, pair) in frame.iter_mut().zip(pcm.as_chunks::<2>().0) {
            *value = f32::from(i16::from_le_bytes(*pair)) / 32768.0;
        }
        let now = Instant::now();
        if now >= self.next_check {
            if self.level.is_none() {
                self.level = CaptureLevel::find(PortAudio::is_steam_output);
            }
            let db = self.level.as_ref().and_then(CaptureLevel::db);
            self.dynamics.set_endpoint(db);
            self.meter.endpoint_db = db;
            self.next_check = now
                + if db.is_some() {
                    Duration::from_millis(200)
                } else {
                    self.level = None;
                    Duration::from_secs(2)
                };
        }
        self.dynamics.process(&mut frame);
        let (factor, gain, limiter) = self.dynamics.levels();
        // Peak hold with a gradual fall, without retaining any audio for the UI.
        let factor = self
            .meter
            .endpoint_db
            .filter(|db| *db < 0.0)
            .map_or(factor, |db| 10.0_f32.powf(db / 20.0));
        let peak = frame.iter().map(|v| v.abs()).fold(0.0, f32::max) * factor;
        self.meter.peak = peak.max(self.meter.peak * 0.982);
        self.meter.gain = gain;
        self.meter.limiter = limiter;
        self.ring
            .lock()
            .map_err(|_| "Mic buffer unavailable")?
            .push(&frame, Instant::now());
        Ok(())
    }
}

impl Drop for MicOutput {
    fn drop(&mut self) {
        // SAFETY: a null stream means setup failed before Pa_OpenStream
        // succeeded. Balance Pa_Initialize even in that case.
        unsafe {
            if !self.stream.is_null() {
                (self.api.abort)(self.stream);
                (self.api.close)(self.stream);
            }
            (self.api.terminate)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_speaker_fallback() {
        assert!(PortAudio::is_steam_output(
            "Speakers (Steam Streaming Microphone Wave)"
        ));
        assert!(!PortAudio::is_steam_output(
            "Speakers (Steam Streaming Speakers Wave)"
        ));
        assert!(!PortAudio::is_steam_output("Speakers (Realtek Audio)"));
        assert!(!PortAudio::is_steam_output(
            "Steam Streaming Microphone Monitor"
        ));
    }

    #[test]
    fn paced_input_and_exact_drain_do_not_reprime() {
        let t = Instant::now();
        let mut q = Playout::new();
        let mut out = [0.; SAMPLES];
        for i in 0..2 {
            let now = t + Duration::from_millis(i * 10);
            q.push(&[1.; SAMPLES], now);
            q.render(&mut out, now);
            assert_eq!(out, [0.; SAMPLES]);
        }
        for i in 2..100 {
            let now = t + Duration::from_millis(i * 10);
            if i > 3 {
                q.push(&[1.; SAMPLES], now);
            }
            q.render(&mut out, now);
            assert_eq!(out, [1.; SAMPLES]);
        }
        q.render(&mut out, t + Duration::from_secs(1));
        assert!(!q.playing);
        assert_eq!(q.reserve_ms, 25);
        for i in 0..510 {
            let now = t + Duration::from_millis(1010 + i * 10);
            q.push(&[1.; SAMPLES], now);
            q.render(&mut out, now);
            assert_eq!(out[44], if i < 3 { 0. } else { 1. });
            if i == 3 {
                assert!(out[0] > 0.0 && out[0] < 0.025);
            }
        }
        assert_eq!(q.reserve_ms, 15);
    }

    #[test]
    fn no_step_on_complete_dropout_or_opposite_polarity_restart() {
        let mut q = Playout::new();
        let t = Instant::now();
        let mut out = [0.; SAMPLES];
        for _ in 0..2 {
            q.push(&[0.7; SAMPLES], t);
        }
        for n in 0..3 {
            q.render(&mut out, t + Duration::from_millis(20 + 10 * n));
        }
        assert!((out[0] - 0.7).abs() < 0.017);
        assert_eq!(out[43], 0.);
        for _ in 0..3 {
            q.push(&[-0.7; SAMPLES], t + Duration::from_millis(50));
        }
        q.render(&mut out, t + Duration::from_millis(80));
        assert!(out[0].abs() < 0.017);
        assert_eq!(out[43], -0.7);
        assert!(out.windows(2).all(|s| (s[1] - s[0]).abs() < 0.017));
    }

    #[test]
    fn shed_worker_backlog_during_live_playout() {
        let mut q = Playout::new();
        let t = Instant::now();
        let mut out = [0.; SAMPLES];
        for _ in 0..2 {
            q.push(&[1.; SAMPLES], t);
        }
        q.render(&mut out, t + Duration::from_millis(20));
        for n in 1..=12 {
            q.push(&[n as f32; SAMPLES], t + Duration::from_millis(30));
        }
        q.render(&mut out, t + Duration::from_millis(30));
        assert!(out[0] > 1.0 && out[0] < 1.2);
        assert!(out[44..].iter().all(|&x| x == 8.0));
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
        assert!(rest[CAPACITY - 17] < 20. && rest[CAPACITY - 17] > 18.);
        assert_eq!(rest[CAPACITY - 1], 0.);
        q.push(&[0.5; SAMPLES], later);
        q.render(&mut first, later);
        assert_eq!(first, [0.; 17]);
    }

    #[test]
    #[ignore = "writes a 997 Hz test signal only to the Steam virtual microphone"]
    fn virtual_tone() {
        let mut sink = MicOutput::open().unwrap();
        assert!(sink.push(&[0; 2]).is_err());
        let start = Instant::now();
        for i in 0..190 {
            let mut frame = [0; SAMPLES * 2];
            if (35..135).contains(&i) {
                for (n, dest) in frame.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let phase = (i * SAMPLES + n) as f64 * std::f64::consts::TAU * 997.0 / RATE;
                    dest.copy_from_slice(&((phase.sin() * 1600.) as i16).to_le_bytes());
                }
            }
            sink.push(&frame).unwrap();
            let target = start + Duration::from_millis(10 * (i as u64 + 1));
            std::thread::sleep(target.saturating_duration_since(Instant::now()));
        }
    }
}
