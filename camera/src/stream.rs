//! The camera's one stream. A program's request is only noted; a thread
//! answers it as soon as the next picture is there.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eternal_wire::camera::feed::{self, Asked, FRAMES_PER_SECOND, SIZES, USER_ATTRIBUTE};
use eternal_wire::camera::still;
use windows::core::{implement, IUnknown, Interface, Result, GUID, HRESULT, PROPVARIANT, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SET_NOT_FOUND, HANDLE, S_OK};
use windows::Win32::Media::KernelStreaming::{
    IKsControl, IKsControl_Impl, KSIDENTIFIER, PINNAME_VIDEO_CAPTURE,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
};

use crate::activate::attributes;
use crate::memory::Memory;
use crate::source::{event_methods, no_settings, tell};

/// The id of the camera's only stream.
pub const STREAM: u32 = 0;

/// Pictures the service may hold at once.
const SAMPLES: u32 = 10;
const PICTURE_TIME: Duration = Duration::from_nanos(1_000_000_000 / FRAMES_PER_SECOND as u64);
/// How often to look for a new picture.
const LOOK_EVERY: Duration = Duration::from_millis(3);
/// The last picture again after this long without a new one, so that no
/// program waits for ever.
const REPEAT_AFTER: Duration = Duration::from_millis(100);
/// How often to look for the host while it shows nothing.
const FIND_HOST_EVERY: Duration = Duration::from_millis(500);
/// The service writes the opening program's process id here, over whatever was
/// there before: MF_FRAMESERVER_CLIENTCONTEXT_CLIENTPID.
const PROGRAM: GUID = GUID::from_u128(0x5f8d322e_0fe4_43e4_9e50_d83ecd9fc2b8);

#[implement(IMFMediaStream2, IKsControl)]
pub struct Stream {
    attributes: IMFAttributes,
    descriptor: IMFStreamDescriptor,
    /// Whose pictures these are, as the camera says. Any program can write
    /// that on a camera of its own.
    user_sid: String,
    /// The process id of the program that opened the camera, as Windows says.
    program: u32,
    source: Mutex<Option<IMFMediaSource>>,
    shared: Arc<Shared>,
    worker: Mutex<Option<Worker>>,
}

struct Worker {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

/// What the program's calls and the thread share.
struct Shared(Mutex<State>);

struct State {
    /// `None` once the service shut the camera down.
    events: Option<IMFMediaEventQueue>,
    allocator: Option<IMFVideoSampleAllocator>,
    /// One for each picture asked for, with the caller's token.
    requests: VecDeque<Option<IUnknown>>,
    running: MF_STREAM_STATE,
}

// SAFETY: Media Foundation's objects may be used from any thread.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Stream {
    pub fn new(given: &IMFAttributes) -> Result<Self> {
        let store = attributes()?;
        let types = SIZES
            .iter()
            .map(|size| media_type(size.width, size.height).map(Some))
            .collect::<Result<Vec<_>>>()?;
        // SAFETY: Media Foundation objects made here.
        unsafe {
            store.SetGUID(&MF_DEVICESTREAM_STREAM_CATEGORY, &PINNAME_VIDEO_CAPTURE)?;
            store.SetUINT32(&MF_DEVICESTREAM_STREAM_ID, STREAM)?;
            store.SetUINT32(&MF_DEVICESTREAM_FRAMESERVER_SHARED, 1)?;
            store.SetUINT32(
                &MF_DEVICESTREAM_ATTRIBUTE_FRAMESOURCE_TYPES,
                MFFrameSourceTypes_Color.0 as u32,
            )?;
            let descriptor = MFCreateStreamDescriptor(STREAM, &types)?;
            descriptor
                .GetMediaTypeHandler()?
                .SetCurrentMediaType(types[0].as_ref())?;
            Ok(Self {
                attributes: store,
                descriptor,
                user_sid: user_sid(given),
                program: given.GetUINT32(&PROGRAM).unwrap_or(0),
                source: Mutex::new(None),
                shared: Arc::new(Shared(Mutex::new(State {
                    events: Some(MFCreateEventQueue()?),
                    allocator: None,
                    requests: VecDeque::new(),
                    running: MF_STREAM_STATE_STOPPED,
                }))),
                worker: Mutex::new(None),
            })
        }
    }

    pub fn descriptor(&self) -> IMFStreamDescriptor {
        self.descriptor.clone()
    }

    pub fn attributes(&self) -> IMFAttributes {
        self.attributes.clone()
    }

    pub fn belongs_to(&self, source: IMFMediaSource) {
        *self.source() = Some(source);
    }

    pub fn use_allocator(&self, allocator: IMFVideoSampleAllocator) {
        self.shared.lock().allocator = Some(allocator);
    }

    pub fn is_stopped(&self) -> bool {
        self.shared.lock().running == MF_STREAM_STATE_STOPPED
    }

    fn source(&self) -> MutexGuard<'_, Option<IMFMediaSource>> {
        self.source.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn events(&self) -> Result<IMFMediaEventQueue> {
        let events = self.shared.lock().events.clone();
        events.ok_or_else(|| MF_E_SHUTDOWN.into())
    }

    /// Starts, or starts again with another size.
    pub fn start(&self, wanted: &IMFMediaType) -> Result<()> {
        let size = size_of(wanted)?;
        self.end_worker();
        let mut state = self.shared.lock();
        let events = state.events.clone().ok_or(MF_E_SHUTDOWN)?;
        let allocator = state.allocator.clone().ok_or(MF_E_NOT_INITIALIZED)?;
        state.requests.clear();
        // SAFETY: live objects.
        unsafe {
            if state.running != MF_STREAM_STATE_STOPPED {
                allocator.UninitializeSampleAllocator()?;
            }
            self.descriptor
                .GetMediaTypeHandler()?
                .SetCurrentMediaType(wanted)?;
            allocator.InitializeSampleAllocator(SAMPLES, wanted)?;
        }
        state.running = MF_STREAM_STATE_RUNNING;
        drop(state);
        say(&events, MEStreamStarted)?;
        self.begin_worker(size);
        Ok(())
    }

    pub fn stop(&self) -> Result<()> {
        self.end_worker();
        let mut state = self.shared.lock();
        let events = state.events.clone().ok_or(MF_E_SHUTDOWN)?;
        if state.running == MF_STREAM_STATE_STOPPED {
            return Ok(());
        }
        state.requests.clear();
        state.running = MF_STREAM_STATE_STOPPED;
        if let Some(allocator) = &state.allocator {
            // SAFETY: a live object.
            unsafe { allocator.UninitializeSampleAllocator()? };
        }
        drop(state);
        say(&events, MEStreamStopped)
    }

    pub fn shut_down(&self) {
        self.end_worker();
        let events = {
            let mut state = self.shared.lock();
            state.requests.clear();
            state.allocator = None;
            state.running = MF_STREAM_STATE_STOPPED;
            state.events.take()
        };
        if let Some(events) = events {
            // SAFETY: a live queue.
            let _ = unsafe { events.Shutdown() };
        }
        *self.source() = None;
    }

    fn begin_worker(&self, size: usize) {
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, asked_to_stop) = (self.shared.clone(), stop.clone());
        let (user_sid, program) = (self.user_sid.clone(), self.program);
        let started = std::thread::Builder::new()
            .name("eternal-camera".into())
            .spawn(move || Pictures::new(user_sid, program, size).answer(&shared, &asked_to_stop));
        if let Ok(thread) = started {
            *self.worker() = Some(Worker { stop, thread });
        }
    }

    fn end_worker(&self) {
        let worker = self.worker().take();
        if let Some(worker) = worker {
            worker.stop.store(true, Ordering::Relaxed);
            let _ = worker.thread.join();
        }
    }

    fn worker(&self) -> MutexGuard<'_, Option<Worker>> {
        self.worker.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.end_worker();
    }
}

/// Queues an event without a value.
fn say(events: &IMFMediaEventQueue, what: MF_EVENT_TYPE) -> Result<()> {
    // SAFETY: a live queue, and the value outlives the call.
    unsafe {
        let nothing = PROPVARIANT::default();
        events.QueueEventParamVar(what.0 as u32, &GUID::zeroed(), S_OK, &nothing)
    }
}

/// The user in the attributes the host gave the camera, or nobody.
fn user_sid(given: &IMFAttributes) -> String {
    let mut text = PWSTR::null();
    let mut length = 0;
    // SAFETY: Windows allocates the text, freed after it is copied.
    unsafe {
        let key = GUID::from_u128(USER_ATTRIBUTE);
        if given
            .GetAllocatedString(&key, &mut text, &mut length)
            .is_err()
        {
            return String::new();
        }
        let sid = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0.cast_const().cast()));
        sid
    }
}

/// NV12 in BT.709, 16 to 235, without padding.
fn media_type(width: u32, height: u32) -> Result<IMFMediaType> {
    let pair = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
    let bytes = width * height * 3 / 2;
    // SAFETY: a new object.
    unsafe {
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        kind.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))?;
        kind.SetUINT64(&MF_MT_FRAME_RATE, pair(FRAMES_PER_SECOND, 1))?;
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        for (key, value) in [
            (&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32),
            (&MF_MT_ALL_SAMPLES_INDEPENDENT, 1),
            (&MF_MT_FIXED_SIZE_SAMPLES, 1),
            (&MF_MT_SAMPLE_SIZE, bytes),
            (&MF_MT_DEFAULT_STRIDE, width),
            (&MF_MT_AVG_BITRATE, bytes * 8 * FRAMES_PER_SECOND),
            (&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32),
            (&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32),
            (&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32),
            (&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32),
        ] {
            kind.SetUINT32(key, value)?;
        }
        Ok(kind)
    }
}

/// Which of the sizes this is. A program can only choose what we offer.
fn size_of(wanted: &IMFMediaType) -> Result<usize> {
    // SAFETY: a live object.
    let (kind, size) = unsafe {
        (
            wanted.GetGUID(&MF_MT_SUBTYPE)?,
            wanted.GetUINT64(&MF_MT_FRAME_SIZE)?,
        )
    };
    let size = SIZES
        .iter()
        .position(|s| u64::from(s.width) << 32 | u64::from(s.height) == size);
    size.filter(|_| kind == MFVideoFormat_NV12)
        .ok_or_else(|| MF_E_INVALIDMEDIATYPE.into())
}

event_methods!(Stream_Impl);
no_settings!(Stream_Impl);

impl IMFMediaStream_Impl for Stream_Impl {
    fn GetMediaSource(&self) -> Result<IMFMediaSource> {
        let source = self.source().clone();
        source.ok_or_else(|| MF_E_SHUTDOWN.into())
    }

    fn GetStreamDescriptor(&self) -> Result<IMFStreamDescriptor> {
        self.events()?;
        Ok(self.descriptor.clone())
    }

    fn RequestSample(&self, token: Option<&IUnknown>) -> Result<()> {
        let mut state = self.shared.lock();
        if state.events.is_none() {
            return Err(MF_E_SHUTDOWN.into());
        }
        if state.running == MF_STREAM_STATE_STOPPED {
            return Err(MF_E_MEDIA_SOURCE_WRONGSTATE.into());
        }
        state.requests.push_back(token.cloned());
        Ok(())
    }
}

impl IMFMediaStream2_Impl for Stream_Impl {
    fn SetStreamState(&self, wanted: MF_STREAM_STATE) -> Result<()> {
        let now = self.shared.lock().running;
        match (now, wanted) {
            _ if now == wanted => Ok(()),
            (_, MF_STREAM_STATE_STOPPED) => self.stop(),
            (MF_STREAM_STATE_STOPPED, MF_STREAM_STATE_RUNNING) => {
                // SAFETY: a live object.
                let last = unsafe {
                    self.descriptor
                        .GetMediaTypeHandler()?
                        .GetCurrentMediaType()?
                };
                self.start(&last)
            }
            (MF_STREAM_STATE_RUNNING, MF_STREAM_STATE_PAUSED)
            | (MF_STREAM_STATE_PAUSED, MF_STREAM_STATE_RUNNING) => {
                self.shared.lock().running = wanted;
                Ok(())
            }
            _ => Err(MF_E_INVALID_STATE_TRANSITION.into()),
        }
    }

    fn GetStreamState(&self) -> Result<MF_STREAM_STATE> {
        Ok(self.shared.lock().running)
    }
}

/// The thread's side: where pictures come from, and when the next is due.
struct Pictures {
    user_sid: String,
    program: u32,
    size: usize,
    memory: Option<Memory>,
    find_host_at: Instant,
    still: Option<Vec<u8>>,
    /// The number of the picture shown last, if it was the host's.
    shown: Option<u64>,
    shown_at: Instant,
    still_due: Instant,
}

impl Pictures {
    fn new(user_sid: String, program: u32, size: usize) -> Self {
        let now = Instant::now();
        Self {
            user_sid,
            program,
            size,
            memory: None,
            find_host_at: now,
            still: None,
            shown: None,
            shown_at: now,
            still_due: now,
        }
    }

    fn answer(mut self, shared: &Shared, stop: &AtomicBool) {
        let timer = Timer::new();
        while !stop.load(Ordering::Relaxed) {
            if shared.lock().requests.is_empty() || !self.is_due() {
                timer.wait(LOOK_EVERY);
                continue;
            }
            if let Some(memory) = &self.memory {
                memory.wish.ask(Asked {
                    size: self.size,
                    program: self.program,
                    at_ms: now_ms(),
                });
            }
            // Without a free sample the request stays for the next round.
            if self.deliver(shared).is_err() {
                timer.wait(LOOK_EVERY);
            }
        }
    }

    /// Whether there is something new to show, or it is time to show the same
    /// again.
    fn is_due(&mut self) -> bool {
        let now = Instant::now();
        let mut newest = self.newest();
        if newest.is_none() && now >= self.find_host_at {
            // Also with the memory open: it may be that of a host that ended.
            self.find_host_at = now + FIND_HOST_EVERY;
            self.memory = Memory::open(&self.user_sid);
            newest = self.newest();
        }
        match newest {
            Some(_) => newest != self.shown || now >= self.shown_at + REPEAT_AFTER,
            None => now >= self.still_due,
        }
    }

    /// The host's pictures, while it lets this program see them.
    fn seen(&self) -> Option<&feed::Pictures> {
        let pictures = &self.memory.as_ref()?.pictures;
        pictures.may_be_seen_by(self.program).then_some(pictures)
    }

    fn newest(&self) -> Option<u64> {
        self.seen()?.newest(self.size, now_ms())
    }

    fn deliver(&mut self, shared: &Shared) -> Result<()> {
        let (events, allocator) = {
            let state = shared.lock();
            let events = state.events.clone().ok_or(MF_E_SHUTDOWN)?;
            (events, state.allocator.clone().ok_or(MF_E_SHUTDOWN)?)
        };
        // Without a lock: when a program keeps every sample, Windows waits a
        // second for the next one, and no call to the camera waits with it.
        // SAFETY: live objects; the buffer is unlocked before it is used on.
        let sample = unsafe {
            let sample = allocator.AllocateSample()?;
            let buffer: IMF2DBuffer2 = sample.GetBufferByIndex(0)?.cast()?;
            let (mut rows, mut start) = (std::ptr::null_mut(), std::ptr::null_mut());
            let (mut pitch, mut length) = (0, 0);
            buffer.Lock2DSize(
                MF2DBuffer_LockFlags_Write,
                &mut rows,
                &mut pitch,
                &mut start,
                &mut length,
            )?;
            let drawn = self.draw(rows, pitch, length as usize);
            buffer.Unlock2D()?;
            drawn?;
            sample.SetSampleTime(MFGetSystemTime())?;
            sample.SetSampleDuration((PICTURE_TIME.as_nanos() / 100) as i64)?;
            sample
        };
        if let Some(Some(token)) = shared.lock().requests.pop_front() {
            // SAFETY: live objects.
            unsafe { sample.SetUnknown(&MFSampleExtension_Token, &token)? };
        }
        tell(&events, MEMediaSample, &sample.cast()?)
    }

    /// Fills a sample with the host's picture, or with the still one.
    ///
    /// # Safety
    /// `rows` must hold `length` bytes.
    unsafe fn draw(&mut self, rows: *mut u8, pitch: i32, length: usize) -> Result<()> {
        let size = SIZES[self.size];
        let (width, height) = (size.width as usize, size.height as usize * 3 / 2);
        let pitch = usize::try_from(pitch).unwrap_or(0);
        if rows.is_null() || pitch < width || length < pitch * height {
            return Err(MF_E_BUFFERTOOSMALL.into());
        }
        let now = Instant::now();
        self.shown = self
            .seen()
            // SAFETY: checked above.
            .and_then(|pictures| unsafe { pictures.copy(self.size, now_ms(), rows, pitch) });
        self.shown_at = now;
        if self.shown.is_none() {
            let still = self.still.get_or_insert_with(|| still::picture(size));
            for (row, line) in still.chunks_exact(width).enumerate() {
                // SAFETY: checked above.
                unsafe {
                    line.as_ptr()
                        .copy_to_nonoverlapping(rows.add(row * pitch), width)
                };
            }
        }
        // Keeps the pace on average, also when it was late once.
        self.still_due = (self.still_due + PICTURE_TIME).max(now - PICTURE_TIME);
        Ok(())
    }
}

fn now_ms() -> u64 {
    // SAFETY: always allowed.
    unsafe { GetTickCount64() }
}

/// Waits a few milliseconds exactly, without making Windows' clock faster for
/// the whole PC as `timeBeginPeriod` does.
struct Timer(Option<HANDLE>);

impl Timer {
    fn new() -> Self {
        // SAFETY: a timer of our own, closed below.
        Self(unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
            .ok()
        })
    }

    fn wait(&self, time: Duration) {
        let due = -((time.as_nanos() / 100) as i64);
        if let Some(timer) = self.0 {
            // SAFETY: our timer.
            unsafe {
                if SetWaitableTimer(timer, &due, 0, None, None, false).is_ok() {
                    WaitForSingleObject(timer, 100);
                    return;
                }
            }
        }
        std::thread::sleep(time);
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if let Some(timer) = self.0 {
            // SAFETY: our timer, used no more.
            let _ = unsafe { CloseHandle(timer) };
        }
    }
}
