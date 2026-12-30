//! Windows virtual microphone sink. Keep the x64 PortAudio DLL beside the
//! executable. Never use the default output, even if Steam is unavailable.
use std::ffi::{c_char, c_void, CStr};
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
/// PortAudio startup/teardown must not overlap on different threads.
static EXCLUSIVE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn exclusive() -> Result<parking_lot::MutexGuard<'static, ()>, String> {
    EXCLUSIVE
        .try_lock_for(Duration::from_secs(5))
        .ok_or_else(|| "Microphone already in use".into())
}

struct Playout {
    samples: [f32; CAPACITY],
    head: usize,
    len: usize,
    buffering_since: Option<Instant>,
    last_push: Option<Instant>,
}

impl Playout {
    fn new() -> Self {
        Self {
            samples: [0.0; CAPACITY],
            head: 0,
            len: 0,
            buffering_since: None,
            last_push: None,
        }
    }

    fn push(&mut self, frame: &[f32; SAMPLES], now: Instant) {
        // A new packet can beat the first callback after a driver stall.
        // It must not make the old contents of the ring fresh again.
        self.expire(now);
        self.last_push = Some(now);
        if self.len == 0 {
            self.buffering_since = Some(now);
        }
        let excess = (self.len + SAMPLES).saturating_sub(CAPACITY);
        self.head = (self.head + excess) % CAPACITY;
        self.len -= excess;
        let tail = (self.head + self.len) % CAPACITY;
        let first = SAMPLES.min(CAPACITY - tail);
        self.samples[tail..tail + first].copy_from_slice(&frame[..first]);
        self.samples[..SAMPLES - first].copy_from_slice(&frame[first..]);
        self.len += SAMPLES;
    }

    fn expire(&mut self, now: Instant) {
        if self
            .last_push
            .is_some_and(|at| now.duration_since(at) > Duration::from_millis(160))
        {
            self.len = 0;
            self.buffering_since = None;
        }
    }

    fn render(&mut self, out: &mut [f32], now: Instant) -> bool {
        self.expire(now);
        // A single iPad audio tap can deliver ten frames together. Allow
        // scheduling jitter even when the first burst fills the queue.
        if let Some(since) = self.buffering_since {
            if self.len < 4 * SAMPLES || now.duration_since(since) < Duration::from_millis(35) {
                out.fill(0.0);
                return false;
            }
            self.buffering_since = None;
        }
        let count = self.len.min(out.len());
        let first = count.min(CAPACITY - self.head);
        out[..first].copy_from_slice(&self.samples[self.head..self.head + first]);
        out[first..count].copy_from_slice(&self.samples[..count - first]);
        out[count..].fill(0.0);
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
    ring: Mutex<Playout>,
    gate: Arc<OutputGate>,
}

impl OutputBuffer {
    fn render(&self, samples: &mut [f32], now: Instant) {
        // The callback never waits on the producer or a driver. Check the
        // gate after copying too, so a concurrent Stop discards this buffer.
        if !self.gate.stopped.load(Ordering::Acquire) {
            if let Ok(mut queue) = self.ring.try_lock() {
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

struct PortAudio {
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

    fn is_steam_output(name: &str) -> bool {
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
    let output = unsafe { &*context.cast::<OutputBuffer>() };
    output.render(samples, Instant::now());
    0 // paContinue
}

pub(crate) struct MicOutput {
    api: PortAudio,
    stream: Handle,
    buffer: Arc<OutputBuffer>,
    level: Option<CaptureLevel>,
    next_check: Instant,
    dynamics: Dynamics,
    _exclusive: parking_lot::MutexGuard<'static, ()>,
}

impl MicOutput {
    /// Whether the optional runtime works and Windows has both ends of the
    /// Steam microphone. `Ok(false)` without the runtime. Plays nothing. Can
    /// take as long as the sound drivers do.
    pub(crate) fn check() -> CheckResult {
        let dll = std::env::current_exe()
            .map_err(|e| (Problem::Driver, e.to_string()))?
            .with_file_name(DLL);
        if !dll.is_file() {
            return Ok(false);
        }
        let _exclusive = exclusive().map_err(|e| (Problem::Driver, e))?;
        let api = PortAudio::load().map_err(|e| (Problem::Driver, e))?;
        let output = api.endpoint();
        // Programs can't choose it while its recording side is switched off.
        let input = CaptureLevel::find(PortAudio::is_steam_output).is_some();
        // SAFETY: balances the Pa_Initialize in load. No stream was opened.
        unsafe { (api.terminate)() };
        output.map_err(|e| (Problem::Playback, e))?;
        if !input {
            return Err((
                Problem::Recording,
                "Steam Streaming Microphone recording device unavailable".into(),
            ));
        }
        Ok(true)
    }

    pub(crate) fn open(gate: Arc<OutputGate>) -> Result<Self, String> {
        let exclusive = exclusive()?;
        let mut output = Self {
            api: PortAudio::load()?,
            stream: ptr::null_mut(),
            buffer: Arc::new(OutputBuffer {
                ring: Mutex::new(Playout::new()),
                gate,
            }),
            level: None,
            next_check: Instant::now(),
            dynamics: Dynamics::new(),
            _exclusive: exclusive,
        };
        // The recording endpoint may have been switched off since the offer.
        output.level = Some(
            CaptureLevel::find(PortAudio::is_steam_output)
                .ok_or("Steam Streaming Microphone recording device unavailable")?,
        );
        let params = StreamParameters {
            device: output.api.endpoint()?,
            channels: 1,
            format: PA_FLOAT32,
            latency: 0.03,
            extra: ptr::null_mut(),
        };
        let mut stream = ptr::null_mut();
        // SAFETY: no input, valid output configuration. The context points
        // into the Arc allocation and remains valid even when Self moves.
        let result = unsafe {
            (output.api.open)(
                &mut stream,
                ptr::null(),
                &params,
                RATE,
                0,
                0,
                self::output,
                Arc::as_ptr(&output.buffer).cast_mut().cast(),
            )
        };
        if result < 0 {
            return Err(output.api.error_message(result));
        }
        output.stream = stream;
        let result = unsafe { (output.api.start)(stream) };
        if result < 0 {
            return Err(output.api.error_message(result));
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
            if !self.level.as_ref().is_some_and(CaptureLevel::active) {
                return Err("Steam Streaming Microphone recording device went away".into());
            }
            let db = self.level.as_ref().and_then(CaptureLevel::db);
            self.dynamics.set_endpoint(db);
            self.next_check = now
                + if db.is_some() {
                    Duration::from_millis(200)
                } else {
                    self.level = None;
                    Duration::from_secs(2)
                };
        }
        self.dynamics.process(&mut frame);
        self.buffer
            .ring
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
    fn stop_silences_even_a_callback_whose_worker_cannot_close_the_driver() {
        let gate = Arc::new(OutputGate::default());
        let buffer = OutputBuffer {
            ring: Mutex::new(Playout::new()),
            gate: gate.clone(),
        };
        let now = Instant::now();
        for _ in 0..10 {
            buffer.ring.lock().unwrap().push(&[0.3; SAMPLES], now);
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

    #[test]
    #[ignore = "writes a 997 Hz test signal only to the Steam virtual microphone"]
    fn virtual_tone() {
        assert!(
            MicOutput::check().unwrap(),
            "both Steam endpoints must be present"
        );
        let gate = Arc::new(OutputGate::default());
        let mut sink = MicOutput::open(gate.clone()).unwrap();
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
        assert!(
            gate.progressed(),
            "the hardware callback never pulled a packet"
        );
        gate.stop();
    }
}
