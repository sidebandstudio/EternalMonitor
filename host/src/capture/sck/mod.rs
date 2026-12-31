//! ScreenCaptureKit capture of one display, by `CGDirectDisplayID`: the
//! virtual display in second-screen mode, the main display when mirroring.
//!
//! This file is the policy, plain Rust that needs no permission to test:
//! the stream settings, what each frame status means, how ScreenCaptureKit
//! errors map to what the user is told, the wrong-display guard, and the
//! pacing. [`stream`] is the ScreenCaptureKit side, which needs the Screen
//! Recording grant and so only runs in the signed app.
//!
//! Pacing is sparse, as on Windows: ScreenCaptureKit sends a frame only when
//! the display changes (and marks the rest `Idle`), every new picture goes
//! to the encoder, and a static display costs one resend every
//! `IDLE_KEEPALIVE` (750 ms) while a client watches, never constant-rate
//! repeats. Frames arrive as IOSurface-backed `420v` `CVPixelBuffer`s that
//! go to the VideoToolbox encoder without a copy ([`Surface`]).

pub mod sound;
pub mod stream;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::recovery::{CaptureBlock, CaptureUnavailable};
use super::{FrameUse, IdleGate, IDLE_KEEPALIVE, KEYFRAME_RESEND};
use crate::control::SharedControl;
use crate::input::mac::display::DisplayBounds;

/// `kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange`: what the direct
/// encoder's session takes as is.
pub const PIXEL_FORMAT_420V: u32 = u32::from_be_bytes(*b"420v");

/// The stream's configuration, before it is an `SCStreamConfiguration`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamSettings {
    pub display_id: u32,
    /// Output size in pixels: the display's backing size, so a HiDPI
    /// display is captured at full resolution, not its size in points; or
    /// [`DisplayChoice::picture`].
    pub width: u32,
    pub height: u32,
    /// `minimumFrameInterval` is 1/fps. macOS 15 defaults it to 1/60, so a
    /// 120 Hz stream must ask.
    pub fps: u32,
    pub pixel_format: u32,
    pub shows_cursor: bool,
    /// Buffers ScreenCaptureKit may have outstanding: the encoder's, the
    /// capture slot's, the cached keepalive frame, and two in flight.
    pub queue_depth: u32,
}

impl StreamSettings {
    pub fn new(display_id: u32, pixels: (u32, u32), fps: u32) -> Self {
        Self {
            display_id,
            // 4:2:0 needs even sizes.
            width: pixels.0.max(2) & !1,
            height: pixels.1.max(2) & !1,
            fps: fps.clamp(1, 240),
            pixel_format: PIXEL_FORMAT_420V,
            shows_cursor: true,
            queue_depth: 5,
        }
    }
}

/// `SCFrameStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStatus {
    /// A new picture.
    Complete,
    /// Nothing changed since the last frame.
    Idle,
    Blank,
    Suspended,
    Started,
    Stopped,
    Unknown(i64),
}

impl FrameStatus {
    pub fn from_raw(raw: i64) -> Self {
        match raw {
            0 => Self::Complete,
            1 => Self::Idle,
            2 => Self::Blank,
            3 => Self::Suspended,
            4 => Self::Started,
            5 => Self::Stopped,
            other => Self::Unknown(other),
        }
    }
}

/// Why a stream could not start or stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureFailure {
    /// Screen Recording is off for this app. Nothing changes until the
    /// user turns it on (and often reopens the app).
    PermissionDenied,
    /// The display is not among the ones ScreenCaptureKit offers: a
    /// virtual display that went away, or one it has not listed yet.
    DisplayNotFound(u32),
    /// The system stopped the stream (sleep, a display reconfiguration, the
    /// capture service restarting). Starting again usually works.
    Interrupted(i64),
    /// The user clicked Stop Sharing in macOS' own menu.
    StoppedByUser,
    Failed(String),
}

/// The capture stage ended because the user stopped sharing in macOS' menu:
/// streaming stops as with Stop in the window.
#[derive(Debug)]
pub struct StoppedByUser;

impl std::fmt::Display for StoppedByUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("sharing was stopped in the macOS menu")
    }
}

impl std::error::Error for StoppedByUser {}

/// `SCStreamErrorDomain`.
pub const SC_STREAM_ERROR_DOMAIN: &str = "com.apple.ScreenCaptureKit.SCStreamErrorDomain";

/// Maps an `NSError` from ScreenCaptureKit. `preflight` is
/// `CGPreflightScreenCaptureAccess()`: without the grant, every failure is
/// the grant's, whatever code the call reported.
pub fn classify_error(
    domain: &str,
    code: i64,
    description: &str,
    preflight: bool,
) -> CaptureFailure {
    if !preflight {
        return CaptureFailure::PermissionDenied;
    }
    if domain != SC_STREAM_ERROR_DOMAIN {
        return CaptureFailure::Failed(format!("{domain} {code}: {description}"));
    }
    match code {
        // UserDeclined.
        -3801 => CaptureFailure::PermissionDenied,
        // NoDisplayList, NoCaptureSource.
        -3814 | -3815 => CaptureFailure::DisplayNotFound(0),
        // ConnectionInvalid, ConnectionInterrupted, SystemStoppedStream.
        -3804 | -3805 | -3821 => CaptureFailure::Interrupted(code),
        // UserStopped.
        -3817 => CaptureFailure::StoppedByUser,
        _ => CaptureFailure::Failed(format!("ScreenCaptureKit {code}: {description}")),
    }
}

impl CaptureFailure {
    /// The error the capture stage returns. A missing grant, and a pause
    /// macOS makes (the screen locks or sleeps, another user takes over, the
    /// displays change), are blocked states: the stage waits and captures
    /// again by itself, and the GUI says why. `away` is what macOS says about
    /// the screen now ([`super::mac_screen::away`]): whatever ended capture
    /// while nobody can see it is no fault either.
    pub fn into_error(
        self,
        away: Option<CaptureBlock>,
    ) -> Box<dyn std::error::Error + Send + Sync> {
        let paused = |block, detail| Box::new(CaptureUnavailable { block, detail });
        match self {
            Self::StoppedByUser => Box::new(StoppedByUser),
            Self::PermissionDenied => paused(
                CaptureBlock::ScreenRecordingDenied,
                "Screen Recording is not allowed for EternalMonitor".into(),
            ),
            Self::DisplayNotFound(id) => paused(
                away.unwrap_or(CaptureBlock::DisplayChanging),
                format!("display {id} is not available to capture"),
            ),
            Self::Interrupted(code) => paused(
                away.unwrap_or(CaptureBlock::DisplayChanging),
                format!("the system stopped screen capture ({code})"),
            ),
            Self::Failed(why) => match away {
                Some(block) => paused(block, why),
                None => why.into(),
            },
        }
    }
}

/// Whether a frame's `screenRect` (global points) is the display it was
/// meant to show. After a display reconfiguration ScreenCaptureKit has
/// been seen to deliver another virtual display's frames (FB17797423);
/// those must never reach the client, whose input maps onto `bounds`.
pub fn is_from_display(screen_rect: DisplayBounds, bounds: DisplayBounds) -> bool {
    const SLOP: f64 = 1.0;
    (screen_rect.x - bounds.x).abs() <= SLOP
        && (screen_rect.y - bounds.y).abs() <= SLOP
        && (screen_rect.width - bounds.width).abs() <= SLOP
        && (screen_rect.height - bounds.height).abs() <= SLOP
}

/// After a requested key picture, a still desktop needs more detail.
/// On M1 Max, HEVC at 2670×1878 needed 23 more frames to make text sharp
/// again. Allow for the capture loop waking a little late. The extra
/// frames stop at the same deadline, even if the loop falls behind.
const SETTLE_EVERY: Duration = Duration::from_millis(22);
const SETTLE_FOR: Duration = Duration::from_millis(600);

/// Where the stream stands with its last needed key picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyPicture {
    /// A device waits for one.
    Wanted,
    /// It went out a moment ago.
    Settling,
    Settled,
}

impl KeyPicture {
    pub fn of(shared: &SharedControl, now_ms: u64) -> Self {
        let made = shared.key_picture_ms.load(Ordering::SeqCst);
        if shared.force_next_idr.load(Ordering::SeqCst) {
            Self::Wanted
        } else if now_ms.saturating_sub(made) < SETTLE_FOR.as_millis() as u64 {
            Self::Settling
        } else {
            Self::Settled
        }
    }
}

/// What the capture loop does with each delivery and each quiet moment.
pub(crate) struct SparsePacing {
    gate: IdleGate,
    last_sent: Option<Instant>,
}

impl SparsePacing {
    pub fn new() -> Self {
        Self {
            gate: IdleGate::new(),
            last_sent: None,
        }
    }

    /// A delivered frame: publish it, cache it, or (with no new picture)
    /// ignore it. Idle frames are never repeated here; the keepalive covers
    /// a static display.
    pub fn on_frame(
        &mut self,
        status: FrameStatus,
        watching: bool,
        now: Instant,
    ) -> Option<FrameUse> {
        if status != FrameStatus::Complete {
            return None;
        }
        let action = self.gate.on_frame(watching, now);
        if action == FrameUse::Publish {
            self.last_sent = Some(now);
        }
        Some(action)
    }

    /// How long until the cached picture is due again; `None` when no
    /// resend should happen (nobody watching, or nothing cached yet).
    pub fn keepalive_in(
        &self,
        watching: bool,
        have_frame: bool,
        key: KeyPicture,
        now: Instant,
    ) -> Option<Duration> {
        if !watching || !have_frame {
            return None;
        }
        let every = match key {
            KeyPicture::Wanted => KEYFRAME_RESEND,
            KeyPicture::Settling => SETTLE_EVERY,
            KeyPicture::Settled => IDLE_KEEPALIVE,
        };
        Some(match self.last_sent {
            Some(sent) => (sent + every).saturating_duration_since(now),
            // A viewer arrived while the display sat still: send at once.
            None => Duration::ZERO,
        })
    }

    pub fn resent(&mut self, now: Instant) {
        self.last_sent = Some(now);
    }

    /// A viewer left: the next one gets the cached picture at once.
    pub fn viewer_left(&mut self) {
        self.last_sent = None;
    }
}

/// Which display to capture, asked on every pass of the capture loop.
pub trait DisplayChoice {
    /// `None` while there is nobody to capture for.
    fn display(&mut self, now: Instant) -> Option<u32>;
    /// The size `display_id` is captured in when that isn't its own: a second
    /// screen's desktop is drawn larger or smaller than the device's screen,
    /// and always goes there in the device's own pixels.
    fn picture(&self, _display_id: u32) -> Option<(u32, u32)> {
        None
    }
    /// ScreenCaptureKit does not offer `display_id`. Returns whether to
    /// ask again (another display may be chosen) instead of failing.
    fn not_listed(&mut self, display_id: u32, now: Instant) -> bool;
}

/// The longest the capture thread goes without a heartbeat while it waits
/// on ScreenCaptureKit.
pub(crate) const HEARTBEAT_SLICE: Duration = Duration::from_millis(50);
/// The pause between one answer and the next question.
pub(crate) const LIST_POLL: Duration = Duration::from_millis(250);
/// How long, in wall-clock time, starting a stream may wait for
/// ScreenCaptureKit to describe its display.
pub(crate) const STARTUP_WAIT: Duration = Duration::from_secs(4);

/// Runs blocking ScreenCaptureKit queries one at a time on a thread of its
/// own, so the capture thread never blocks on one. A query still running is
/// never joined by another, and its answer is collected whenever it
/// arrives.
pub(crate) struct Worker<A> {
    questions: std::sync::mpsc::Sender<u32>,
    answers: std::sync::mpsc::Receiver<(u32, A)>,
    outstanding: Option<u32>,
}

impl<A: Send + 'static> Worker<A> {
    pub(crate) fn spawn(name: &str, query: impl Fn(u32) -> A + Send + 'static) -> Self {
        let (questions, incoming) = std::sync::mpsc::channel::<u32>();
        let (reply, answers) = std::sync::mpsc::channel();
        // Ends when the worker is dropped and any query in hand returns.
        let spawned = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                for question in incoming {
                    if reply.send((question, query(question))).is_err() {
                        break;
                    }
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, name, "Could not start a ScreenCaptureKit query thread");
        }
        Self {
            questions,
            answers,
            outstanding: None,
        }
    }

    /// Asks about `display_id`, unless a query is still running.
    pub(crate) fn ask(&mut self, display_id: u32) {
        if self.outstanding.is_none() && self.questions.send(display_id).is_ok() {
            self.outstanding = Some(display_id);
        }
    }

    pub(crate) fn busy(&self) -> bool {
        self.outstanding.is_some()
    }

    /// The running query's answer, waiting up to `timeout` for it.
    pub(crate) fn answer(&mut self, timeout: Duration) -> Option<(u32, A)> {
        self.outstanding?;
        let answer = self.answers.recv_timeout(timeout).ok()?;
        self.outstanding = None;
        Some(answer)
    }
}

/// Every display ScreenCaptureKit offers, by ID: one answer serves any
/// display, including one asked about before.
pub(crate) type Snapshot<T> = Result<Vec<(u32, T)>, CaptureFailure>;

#[derive(Debug, PartialEq)]
pub(crate) enum Lookup<T> {
    Found(T),
    /// Not offered, or no answer in time.
    Missing,
    Failed(CaptureFailure),
}

/// Waits up to `limit` of wall-clock time for ScreenCaptureKit to offer
/// `display_id`, calling `heartbeat` at least every `HEARTBEAT_SLICE`.
pub(crate) fn find_bounded<T: Send + 'static>(
    worker: &mut Worker<Snapshot<T>>,
    display_id: u32,
    limit: Duration,
    heartbeat: &mut dyn FnMut(),
) -> Lookup<T> {
    let deadline = Instant::now() + limit;
    let mut ask_at = Instant::now();
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Lookup::Missing;
        }
        if now >= ask_at {
            worker.ask(display_id);
        }
        let slice = HEARTBEAT_SLICE.min(deadline - now);
        match worker.answer(slice) {
            Some((_, Ok(displays))) => {
                match displays.into_iter().find(|(id, _)| *id == display_id) {
                    Some((_, display)) => return Lookup::Found(display),
                    None => ask_at = Instant::now() + LIST_POLL,
                }
            }
            Some((_, Err(failure))) => return Lookup::Failed(failure),
            None if !worker.busy() => std::thread::sleep(slice),
            None => {}
        }
        heartbeat();
    }
}

/// The display a stream starts on, and ScreenCaptureKit's description of
/// it, once there is someone to capture for (`nobody` runs until then);
/// `None` if `stopping` says so first. A display that is not found in time
/// is handed back to `choice`, which picks another (the main display) or
/// gives up; giving up fails the stage, after heartbeats all the way.
pub(crate) fn resolve_start<T: Send + 'static>(
    choice: &mut dyn DisplayChoice,
    worker: &mut Worker<Snapshot<T>>,
    limit: Duration,
    heartbeat: &mut dyn FnMut(),
    nobody: &mut dyn FnMut(),
    stopping: &dyn Fn() -> bool,
) -> Result<Option<(u32, T)>, CaptureFailure> {
    loop {
        if stopping() {
            return Ok(None);
        }
        let Some(display_id) = choice.display(Instant::now()) else {
            heartbeat();
            nobody();
            std::thread::sleep(HEARTBEAT_SLICE);
            continue;
        };
        match find_bounded(worker, display_id, limit, heartbeat) {
            Lookup::Found(display) => return Ok(Some((display_id, display))),
            Lookup::Missing | Lookup::Failed(CaptureFailure::DisplayNotFound(_)) => {
                if !choice.not_listed(display_id, Instant::now()) {
                    return Err(CaptureFailure::DisplayNotFound(display_id));
                }
            }
            Lookup::Failed(failure) => return Err(failure),
        }
    }
}

/// What the capture loop takes from ScreenCaptureKit's queue.
#[derive(Debug, PartialEq)]
pub enum Delivery<T> {
    Frame(T),
    /// The stream stopped. Seen before any frame still queued.
    Stopped(CaptureFailure),
}

struct MailboxState<T> {
    frames: std::collections::VecDeque<T>,
    stopped: Option<CaptureFailure>,
}

struct MailboxShared<T> {
    state: parking_lot::Mutex<MailboxState<T>>,
    changed: parking_lot::Condvar,
    capacity: usize,
}

/// ScreenCaptureKit's side: frames go into a small queue and are dropped
/// when the capture loop is behind (holding more would hold more of
/// ScreenCaptureKit's buffers); the stream's stop is kept apart, so it can
/// never be lost to a full queue.
pub struct Mailbox<T>(Arc<MailboxShared<T>>);

/// The capture loop's side.
pub struct Inbox<T>(Arc<MailboxShared<T>>);

pub fn mailbox<T>(capacity: usize) -> (Mailbox<T>, Inbox<T>) {
    let shared = Arc::new(MailboxShared {
        state: parking_lot::Mutex::new(MailboxState {
            frames: std::collections::VecDeque::with_capacity(capacity),
            stopped: None,
        }),
        changed: parking_lot::Condvar::new(),
        capacity,
    });
    (Mailbox(Arc::clone(&shared)), Inbox(shared))
}

impl<T> Mailbox<T> {
    /// Queues a frame; false if the queue was full and it was dropped.
    pub fn frame(&self, frame: T) -> bool {
        let mut state = self.0.state.lock();
        if state.frames.len() >= self.0.capacity {
            return false;
        }
        state.frames.push_back(frame);
        self.0.changed.notify_one();
        true
    }

    /// Records the stream's stop (the first one wins) and wakes the loop.
    pub fn stop(&self, failure: CaptureFailure) {
        let mut state = self.0.state.lock();
        state.stopped.get_or_insert(failure);
        self.0.changed.notify_one();
    }
}

impl<T> Inbox<T> {
    /// Whether the stream has stopped, without taking a frame.
    pub fn stopped(&self) -> Option<CaptureFailure> {
        self.0.state.lock().stopped.clone()
    }

    /// The stop if there is one, else the next frame, waiting up to
    /// `timeout` for either.
    pub fn next(&self, timeout: Duration) -> Option<Delivery<T>> {
        let mut state = self.0.state.lock();
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(failure) = &state.stopped {
                return Some(Delivery::Stopped(failure.clone()));
            }
            if let Some(frame) = state.frames.pop_front() {
                return Some(Delivery::Frame(frame));
            }
            if self.0.changed.wait_until(&mut state, deadline).timed_out() {
                return None;
            }
        }
    }
}

/// What the capture loop does next. A stopped stream ends the loop before
/// anything else, so cached-frame keepalives never stand in for capture
/// (and keep the watchdog quiet) after the stream is gone.
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    Fail(CaptureFailure),
    Resend,
    Wait,
}

pub(crate) fn next_step<T>(inbox: &Inbox<T>, keepalive_due: bool) -> Step {
    match inbox.stopped() {
        Some(failure) => Step::Fail(failure),
        None if keepalive_due => Step::Resend,
        None => Step::Wait,
    }
}

/// An IOSurface-backed `CVPixelBuffer` from ScreenCaptureKit, retained for
/// as long as the encoder or the keepalive cache holds it.
pub struct Surface(std::ptr::NonNull<std::ffi::c_void>);

mod surface_ffi {
    use std::ffi::c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        pub fn CFRetain(cf: *const c_void) -> *const c_void;
        pub fn CFRelease(cf: *const c_void);
    }
    #[link(name = "CoreVideo", kind = "framework")]
    extern "C" {
        pub fn CVPixelBufferGetWidth(buffer: *mut c_void) -> usize;
        pub fn CVPixelBufferGetHeight(buffer: *mut c_void) -> usize;
        pub fn CVPixelBufferGetPixelFormatType(buffer: *mut c_void) -> u32;
        pub fn CVPixelBufferLockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
        pub fn CVPixelBufferUnlockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
        pub fn CVPixelBufferGetBaseAddress(buffer: *mut c_void) -> *mut u8;
        pub fn CVPixelBufferGetBytesPerRow(buffer: *mut c_void) -> usize;
        pub fn CVPixelBufferGetBaseAddressOfPlane(buffer: *mut c_void, plane: usize) -> *mut u8;
        pub fn CVPixelBufferGetBytesPerRowOfPlane(buffer: *mut c_void, plane: usize) -> usize;
        pub fn CVPixelBufferCreate(
            allocator: *const c_void,
            width: usize,
            height: usize,
            format: u32,
            attributes: *const c_void,
            buffer: *mut *mut c_void,
        ) -> i32;
    }
    /// `kCVPixelBufferLock_ReadOnly`.
    pub const LOCK_READ_ONLY: u64 = 1;
}

/// `kCVPixelFormatType_32BGRA`.
pub const PIXEL_FORMAT_BGRA: u32 = u32::from_be_bytes(*b"BGRA");
/// `kCVPixelFormatType_420YpCbCr8BiPlanarFullRange`.
pub const PIXEL_FORMAT_420F: u32 = u32::from_be_bytes(*b"420f");

/// One BT.709 YCbCr sample as BGRA, from video (16..235) or full range.
fn bt709_to_bgra(y: u8, cb: u8, cr: u8, full_range: bool) -> [u8; 4] {
    let (y, cb, cr) = (f32::from(y), f32::from(cb) - 128.0, f32::from(cr) - 128.0);
    let (y, chroma) = if full_range {
        (y, 1.0)
    } else {
        ((y - 16.0) * 255.0 / 219.0, 255.0 / 224.0)
    };
    let (cb, cr) = (cb * chroma, cr * chroma);
    let r = y + 1.5748 * cr;
    let g = y - 0.1873 * cb - 0.4681 * cr;
    let b = y + 1.8556 * cb;
    let byte = |v: f32| v.round().clamp(0.0, 255.0) as u8;
    [byte(b), byte(g), byte(r), 255]
}

// SAFETY: a CVPixelBuffer is a reference-counted CF object. Retain and
// release are thread-safe, and the host only reads its size and hands it
// to VideoToolbox, which reads the pixels.
unsafe impl Send for Surface {}
unsafe impl Sync for Surface {}

impl Surface {
    /// Retains `raw` (a `CVPixelBufferRef` on loan from a sample buffer).
    ///
    /// # Safety
    /// `raw` must be null or a valid `CVPixelBuffer`.
    pub unsafe fn retain(raw: *mut std::ffi::c_void) -> Option<Self> {
        let raw = std::ptr::NonNull::new(raw)?;
        surface_ffi::CFRetain(raw.as_ptr());
        Some(Self(raw))
    }

    /// The buffer, still owned by this `Surface`.
    pub fn as_raw(&self) -> *mut std::ffi::c_void {
        self.0.as_ptr()
    }

    /// A new +1 reference for a consumer that releases it itself.
    pub fn retained_raw(&self) -> *mut std::ffi::c_void {
        // SAFETY: valid for our lifetime; the caller owns the new reference.
        unsafe { surface_ffi::CFRetain(self.0.as_ptr()) };
        self.0.as_ptr()
    }

    /// The picture as packed BGRA, for an encoder that takes CPU frames
    /// (the FFmpeg path). Copies BGRA buffers row by row and converts
    /// ScreenCaptureKit's 420v (or 420f) with BT.709, the matrix capture
    /// asks for.
    pub fn to_bgra(&self) -> Result<Vec<u8>, String> {
        use surface_ffi::*;
        let raw = self.0.as_ptr();
        let (width, height) = self.size();
        let (w, h) = (width as usize, height as usize);
        // SAFETY: a valid pixel buffer, locked read-only for the reads below
        // and unlocked before returning; every read stays inside the rows
        // and planes CoreVideo reports.
        unsafe {
            let format = CVPixelBufferGetPixelFormatType(raw);
            if CVPixelBufferLockBaseAddress(raw, LOCK_READ_ONLY) != 0 {
                return Err("could not lock the capture buffer".into());
            }
            let mut out = vec![0u8; w * h * 4];
            let result = match format {
                PIXEL_FORMAT_BGRA => {
                    let base = CVPixelBufferGetBaseAddress(raw);
                    let stride = CVPixelBufferGetBytesPerRow(raw);
                    for row in 0..h {
                        let src = std::slice::from_raw_parts(base.add(row * stride), w * 4);
                        out[row * w * 4..(row + 1) * w * 4].copy_from_slice(src);
                    }
                    Ok(())
                }
                PIXEL_FORMAT_420V | PIXEL_FORMAT_420F => {
                    let full_range = format == PIXEL_FORMAT_420F;
                    let luma = CVPixelBufferGetBaseAddressOfPlane(raw, 0);
                    let luma_stride = CVPixelBufferGetBytesPerRowOfPlane(raw, 0);
                    let chroma = CVPixelBufferGetBaseAddressOfPlane(raw, 1);
                    let chroma_stride = CVPixelBufferGetBytesPerRowOfPlane(raw, 1);
                    for row in 0..h {
                        let y_row = std::slice::from_raw_parts(luma.add(row * luma_stride), w);
                        let c_row = std::slice::from_raw_parts(
                            chroma.add((row / 2) * chroma_stride),
                            w.div_ceil(2) * 2,
                        );
                        let out_row = &mut out[row * w * 4..(row + 1) * w * 4];
                        let (pixels, _) = out_row.as_chunks_mut::<4>();
                        for (column, (&luma, pixel)) in
                            y_row.iter().zip(pixels.iter_mut()).enumerate()
                        {
                            let pair = (column / 2) * 2;
                            *pixel = bt709_to_bgra(luma, c_row[pair], c_row[pair + 1], full_range);
                        }
                    }
                    Ok(())
                }
                other => Err(format!(
                    "capture buffer format {:?} is not BGRA or 420v",
                    other.to_be_bytes().map(char::from)
                )),
            };
            CVPixelBufferUnlockBaseAddress(raw, LOCK_READ_ONLY);
            result.map(|()| out)
        }
    }

    /// A new BGRA pixel buffer holding `bgra` (tightly packed). Tests and
    /// tools build capture-like frames with this.
    #[doc(hidden)]
    pub fn from_bgra(width: u32, height: u32, bgra: &[u8]) -> Option<Self> {
        Self::filled(width, height, PIXEL_FORMAT_BGRA, |raw| {
            // SAFETY: a locked BGRA buffer of this size.
            unsafe {
                let base = surface_ffi::CVPixelBufferGetBaseAddress(raw);
                let stride = surface_ffi::CVPixelBufferGetBytesPerRow(raw);
                let row_bytes = width as usize * 4;
                for row in 0..height as usize {
                    std::ptr::copy_nonoverlapping(
                        bgra[row * row_bytes..].as_ptr(),
                        base.add(row * stride),
                        row_bytes,
                    );
                }
            }
        })
    }

    fn filled(
        width: u32,
        height: u32,
        format: u32,
        fill: impl FnOnce(*mut std::ffi::c_void),
    ) -> Option<Self> {
        use surface_ffi::*;
        let mut raw = std::ptr::null_mut();
        // SAFETY: plain creation; the +1 result is owned by the Surface.
        unsafe {
            if CVPixelBufferCreate(
                std::ptr::null(),
                width as usize,
                height as usize,
                format,
                std::ptr::null(),
                &mut raw,
            ) != 0
            {
                return None;
            }
            let surface = Self(std::ptr::NonNull::new(raw)?);
            if CVPixelBufferLockBaseAddress(raw, 0) != 0 {
                return None;
            }
            fill(raw);
            CVPixelBufferUnlockBaseAddress(raw, 0);
            Some(surface)
        }
    }

    pub fn size(&self) -> (u32, u32) {
        // SAFETY: valid for our lifetime.
        unsafe {
            (
                surface_ffi::CVPixelBufferGetWidth(self.0.as_ptr()) as u32,
                surface_ffi::CVPixelBufferGetHeight(self.0.as_ptr()) as u32,
            )
        }
    }
}

impl Clone for Surface {
    fn clone(&self) -> Self {
        // SAFETY: valid for our lifetime; the clone owns the new reference.
        unsafe { surface_ffi::CFRetain(self.0.as_ptr()) };
        Self(self.0)
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: we own exactly one reference.
        unsafe { surface_ffi::CFRelease(self.0.as_ptr()) };
    }
}

impl std::fmt::Debug for Surface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (width, height) = self.size();
        write!(f, "Surface({width}x{height})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn settings_capture_backing_pixels_with_the_cursor_in_420v() {
        let duo = StreamSettings::new(7, (2670, 1878), 120);
        assert_eq!(
            duo,
            StreamSettings {
                display_id: 7,
                width: 2670,
                height: 1878,
                fps: 120,
                pixel_format: PIXEL_FORMAT_420V,
                shows_cursor: true,
                queue_depth: 5,
            }
        );
        assert_eq!(PIXEL_FORMAT_420V, 0x3432_3076);
        let odd = StreamSettings::new(1, (3441, 1441), 0);
        assert_eq!((odd.width, odd.height, odd.fps), (3440, 1440, 1));
    }

    /// A 5K screen that looks like 2560x1440, captured smaller than it is.
    #[test]
    fn a_touch_lands_where_a_screen_captured_smaller_shows_it() {
        use crate::input::mac::display::{
            norm_to_display_point, point_to_capture_pixel, CapturePixels,
        };
        let bounds = DisplayBounds {
            x: -2560.0,
            y: 100.0,
            width: 2560.0,
            height: 1440.0,
        };
        let capture = CapturePixels {
            width: 3812,
            height: 2144,
        };
        for (at, point, pixel) in [
            ((0, 0), (-2560.0, 100.0), (0, 0)),
            ((32_768, 32_768), (-1280.0, 820.0), (1906, 1072)),
            ((65_535, 65_535), (0.0, 1540.0), (3811, 2143)),
        ] {
            let touched = norm_to_display_point(at.0, at.1, bounds);
            let off = ((touched.0 - point.0).abs(), (touched.1 - point.1).abs());
            assert!(off.0 <= 1.0 && off.1 <= 1.0, "{at:?} lands on {touched:?}");
            let shown = point_to_capture_pixel(touched.0, touched.1, bounds, capture);
            assert!(
                shown.0.abs_diff(pixel.0) <= 1 && shown.1.abs_diff(pixel.1) <= 1,
                "{at:?} shows at {shown:?}"
            );
        }
    }

    #[test]
    fn frame_statuses_map_from_sc_frame_status() {
        let all: Vec<_> = (0..=6).map(FrameStatus::from_raw).collect();
        assert_eq!(
            all,
            [
                FrameStatus::Complete,
                FrameStatus::Idle,
                FrameStatus::Blank,
                FrameStatus::Suspended,
                FrameStatus::Started,
                FrameStatus::Stopped,
                FrameStatus::Unknown(6)
            ]
        );
    }

    #[test]
    fn a_missing_grant_is_a_clear_blocked_state_whatever_the_code() {
        for (domain, code) in [
            (SC_STREAM_ERROR_DOMAIN, -3801),
            (SC_STREAM_ERROR_DOMAIN, -3802),
            ("NSOSStatusErrorDomain", -1),
        ] {
            assert_eq!(
                classify_error(domain, code, "", false),
                CaptureFailure::PermissionDenied
            );
        }
        // The user declined even though preflight said yes.
        assert_eq!(
            classify_error(SC_STREAM_ERROR_DOMAIN, -3801, "", true),
            CaptureFailure::PermissionDenied
        );
        let error = CaptureFailure::PermissionDenied.into_error(None);
        let blocked = error
            .downcast_ref::<CaptureUnavailable>()
            .expect("a blocked state, retried by the stage");
        assert_eq!(blocked.block, CaptureBlock::ScreenRecordingDenied);
    }

    #[test]
    fn a_pause_macos_makes_is_waited_out_and_a_fault_restarts() {
        assert_eq!(
            classify_error(SC_STREAM_ERROR_DOMAIN, -3815, "", true),
            CaptureFailure::DisplayNotFound(0)
        );
        assert_eq!(
            classify_error(SC_STREAM_ERROR_DOMAIN, -3821, "", true),
            CaptureFailure::Interrupted(-3821)
        );
        let CaptureFailure::Failed(why) =
            classify_error(SC_STREAM_ERROR_DOMAIN, -3812, "bad parameter", true)
        else {
            panic!()
        };
        assert!(
            why.contains("-3812") && why.contains("bad parameter"),
            "{why}"
        );
        assert!(matches!(
            classify_error("NSCocoaErrorDomain", 4, "x", true),
            CaptureFailure::Failed(_)
        ));
        let block = |failure: CaptureFailure, away| {
            let error = failure.into_error(away);
            error
                .downcast_ref::<CaptureUnavailable>()
                .map(|paused| paused.block)
        };
        use CaptureBlock::{DisplayChanging, NoDisplay, SecureDesktop};
        // ConnectionInvalid, ConnectionInterrupted, NoDisplayList,
        // NoCaptureSource and SystemStoppedStream, as macOS sends them when
        // the screen locks, sleeps or shows another user.
        for code in [-3804, -3805, -3814, -3815, -3821] {
            let failure = classify_error(SC_STREAM_ERROR_DOMAIN, code, "", true);
            assert_eq!(block(failure.clone(), None), Some(DisplayChanging));
            for away in [SecureDesktop, NoDisplay] {
                assert_eq!(block(failure.clone(), Some(away)), Some(away), "{code}");
            }
        }
        // Anything else is a fault, unless nobody can see the screen anyway.
        let fault = || CaptureFailure::Failed("x".into());
        assert_eq!(block(fault(), None), None);
        assert_eq!(block(fault(), Some(SecureDesktop)), Some(SecureDesktop));
    }

    #[test]
    fn stop_sharing_in_the_macos_menu_is_a_wish_and_never_waited_out() {
        let failure = classify_error(SC_STREAM_ERROR_DOMAIN, -3817, "", true);
        assert_eq!(failure, CaptureFailure::StoppedByUser);
        for away in [None, Some(CaptureBlock::SecureDesktop)] {
            assert!(failure.clone().into_error(away).is::<StoppedByUser>());
        }
    }

    #[test]
    fn frames_from_another_display_are_recognised() {
        let virtual_display = DisplayBounds {
            x: 3440.0,
            y: 0.0,
            width: 1335.0,
            height: 939.0,
        };
        assert!(is_from_display(virtual_display, virtual_display));
        assert!(is_from_display(
            DisplayBounds {
                x: 3440.5,
                ..virtual_display
            },
            virtual_display
        ));
        // Another virtual display of the same size, placed elsewhere.
        assert!(!is_from_display(
            DisplayBounds {
                x: 4775.0,
                ..virtual_display
            },
            virtual_display
        ));
        // The outer-size display at the same origin.
        assert!(!is_from_display(
            DisplayBounds {
                width: 1017.0,
                height: 699.0,
                ..virtual_display
            },
            virtual_display
        ));
    }

    #[test]
    fn a_static_display_costs_one_resend_per_keepalive_not_constant_repeats() {
        let start = Instant::now();
        let mut pacing = SparsePacing::new();
        // The first picture opens the encoder.
        assert_eq!(
            pacing.on_frame(FrameStatus::Complete, true, start),
            Some(FrameUse::Publish)
        );
        // Ten seconds of a still display at 120 Hz: ScreenCaptureKit sends
        // Idle frames, which publish nothing; only the keepalive resends.
        let mut sent = 0;
        let mut t = start;
        while t < start + Duration::from_secs(10) {
            t += Duration::from_micros(8_333);
            assert_eq!(pacing.on_frame(FrameStatus::Idle, true, t), None);
            if pacing.keepalive_in(true, true, KeyPicture::Settled, t) == Some(Duration::ZERO) {
                pacing.resent(t);
                sent += 1;
            }
        }
        assert_eq!(sent, 13, "one every 750 ms");
        assert!(
            pacing
                .keepalive_in(true, true, KeyPicture::Settled, t)
                .unwrap()
                <= IDLE_KEEPALIVE
        );
    }

    #[test]
    fn a_still_display_answers_a_key_picture_at_once_and_gets_sharp_after_it() {
        let shared = SharedControl::new(0, 1_000_000);
        let start = Instant::now();
        let mut pacing = SparsePacing::new();
        pacing.resent(start);
        let due = |pacing: &SparsePacing, key, at| pacing.keepalive_in(true, true, key, at);

        // Asked for, it doesn't wait for the next keepalive.
        shared.force_next_idr.store(true, Ordering::SeqCst);
        let key = KeyPicture::of(&shared, 5_000);
        assert_eq!(key, KeyPicture::Wanted);
        assert_eq!(due(&pacing, key, start + 200 * MS), Some(Duration::ZERO));

        // The key picture was sent at 5.0 s. Check the real cadence with
        // prompt wakes and again with two milliseconds lost at each wake.
        shared.force_next_idr.store(false, Ordering::SeqCst);
        shared.key_picture_ms.store(5_000, Ordering::SeqCst);
        let made = start + 200 * MS;
        for (late, count) in [(0, 27), (2, 24)] {
            pacing.resent(made);
            let mut at = made;
            let mut sent = 0;
            while at < made + 600 * MS {
                let key = KeyPicture::of(&shared, 5_000 + (at - made).as_millis() as u64);
                let wait = due(&pacing, key, at).unwrap();
                assert!(wait > Duration::ZERO, "don't catch up in a burst");
                at += wait + late * MS;
                let key = KeyPicture::of(&shared, 5_000 + (at - made).as_millis() as u64);
                if due(&pacing, key, at) == Some(Duration::ZERO) {
                    pacing.resent(at);
                    sent += 1;
                }
            }
            assert_eq!(sent, count, "late by {late} ms");
            let quiet = KeyPicture::of(&shared, 5_600);
            assert_eq!(quiet, KeyPicture::Settled);
            assert!(due(&pacing, quiet, made + 600 * MS).unwrap() > 500 * MS);
        }
    }

    #[test]
    fn every_new_picture_is_sent_while_watching_and_cached_while_not() {
        let start = Instant::now();
        let mut pacing = SparsePacing::new();
        for i in 0..120u32 {
            assert_eq!(
                pacing.on_frame(FrameStatus::Complete, true, start + i * 8 * MS),
                Some(FrameUse::Publish)
            );
        }
        // Moving content keeps resetting the keepalive.
        let last = start + 119 * 8 * MS;
        assert_eq!(
            pacing.keepalive_in(true, true, KeyPicture::Settled, last + 100 * MS),
            Some(IDLE_KEEPALIVE - 100 * MS)
        );
        // Nobody watching: pictures are cached, not encoded, and nothing is
        // resent.
        pacing.viewer_left();
        assert_eq!(
            pacing.on_frame(FrameStatus::Complete, false, last + 200 * MS),
            Some(FrameUse::Cache)
        );
        assert_eq!(
            pacing.keepalive_in(false, true, KeyPicture::Settled, last + 5_000 * MS),
            None
        );
        // A viewer arriving at a still display gets the cached picture now.
        assert_eq!(
            pacing.keepalive_in(true, true, KeyPicture::Settled, last + 5_000 * MS),
            Some(Duration::ZERO)
        );
        // Without a cached picture there is nothing to resend.
        assert_eq!(
            SparsePacing::new().keepalive_in(true, false, KeyPicture::Settled, start),
            None
        );
    }

    /// A 420v buffer of one colour, as ScreenCaptureKit delivers.
    fn nv12(width: u32, height: u32, (y, cb, cr): (u8, u8, u8)) -> Surface {
        Surface::filled(width, height, PIXEL_FORMAT_420V, |raw| unsafe {
            let luma = surface_ffi::CVPixelBufferGetBaseAddressOfPlane(raw, 0);
            let luma_stride = surface_ffi::CVPixelBufferGetBytesPerRowOfPlane(raw, 0);
            let chroma = surface_ffi::CVPixelBufferGetBaseAddressOfPlane(raw, 1);
            let chroma_stride = surface_ffi::CVPixelBufferGetBytesPerRowOfPlane(raw, 1);
            for row in 0..height as usize {
                std::ptr::write_bytes(luma.add(row * luma_stride), y, width as usize);
            }
            for row in 0..(height as usize).div_ceil(2) {
                for pair in 0..(width as usize).div_ceil(2) {
                    *chroma.add(row * chroma_stride + pair * 2) = cb;
                    *chroma.add(row * chroma_stride + pair * 2 + 1) = cr;
                }
            }
        })
        .expect("pixel buffer")
    }

    #[test]
    fn bgra_buffers_copy_out_exactly_whatever_their_row_padding() {
        // 37 px wide: CoreVideo pads each row past 148 bytes.
        let (width, height) = (37, 5);
        let bgra: Vec<u8> = (0..width * height * 4)
            .map(|i| (i * 7 % 251) as u8)
            .collect();
        let surface = Surface::from_bgra(width, height, &bgra).unwrap();
        assert_eq!(surface.size(), (width, height));
        assert_eq!(surface.to_bgra().unwrap(), bgra);
    }

    #[test]
    fn video_range_420v_converts_with_bt709() {
        for ((y, cb, cr), bgra) in [
            ((16, 128, 128), [0, 0, 0, 255]),
            ((235, 128, 128), [255, 255, 255, 255]),
            // BT.709 red, green and blue at video range.
            ((63, 102, 240), [0, 0, 255, 255]),
            ((173, 42, 26), [0, 255, 0, 255]),
            ((32, 240, 118), [255, 0, 0, 255]),
        ] {
            let pixels = nv12(6, 4, (y, cb, cr)).to_bgra().unwrap();
            assert_eq!(pixels.len(), 6 * 4 * 4);
            for pixel in pixels.chunks(4) {
                for (got, want) in pixel.iter().zip(bgra) {
                    assert!(
                        got.abs_diff(want) <= 2,
                        "{y},{cb},{cr}: {pixel:?} vs {bgra:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_stop_behind_a_full_queue_still_ends_the_loop() {
        let (mailbox, inbox) = mailbox::<u32>(4);
        for frame in 0..4 {
            assert!(mailbox.frame(frame));
        }
        assert!(!mailbox.frame(99), "a full queue drops frames");
        let failure = CaptureFailure::Interrupted(-3821);
        mailbox.stop(failure.clone());
        // The stop comes first, and keeps coming: no queued frame or
        // keepalive resend can follow it.
        for _ in 0..3 {
            assert_eq!(
                inbox.next(Duration::ZERO),
                Some(Delivery::Stopped(failure.clone()))
            );
        }
        assert_eq!(next_step(&inbox, true), Step::Fail(failure.clone()));
        // A later stop does not replace the first.
        mailbox.stop(CaptureFailure::PermissionDenied);
        assert_eq!(inbox.stopped(), Some(failure));
    }

    #[test]
    fn a_stop_wakes_a_waiting_loop() {
        let (mailbox, inbox) = mailbox::<u32>(4);
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(50 * MS);
            mailbox.stop(CaptureFailure::Interrupted(-3805));
        });
        let start = Instant::now();
        assert_eq!(
            inbox.next(Duration::from_secs(10)),
            Some(Delivery::Stopped(CaptureFailure::Interrupted(-3805)))
        );
        assert!(start.elapsed() < Duration::from_secs(5));
        stopper.join().unwrap();
    }

    #[test]
    fn frames_flow_in_order_and_keepalives_run_while_the_stream_lives() {
        let (mailbox, inbox) = mailbox::<u32>(4);
        assert_eq!(inbox.next(MS), None);
        assert_eq!(next_step(&inbox, false), Step::Wait);
        assert_eq!(next_step(&inbox, true), Step::Resend);
        mailbox.frame(1);
        mailbox.frame(2);
        assert_eq!(inbox.next(Duration::ZERO), Some(Delivery::Frame(1)));
        assert_eq!(inbox.next(Duration::ZERO), Some(Delivery::Frame(2)));
    }

    const VIRTUAL: u32 = 7;
    const MAIN: u32 = 1;

    /// Prefers the virtual display until told it is not offered.
    #[derive(Default)]
    struct PreferVirtual {
        unlisted: bool,
    }

    impl DisplayChoice for PreferVirtual {
        fn display(&mut self, _now: Instant) -> Option<u32> {
            Some(if self.unlisted { MAIN } else { VIRTUAL })
        }
        fn not_listed(&mut self, display_id: u32, _now: Instant) -> bool {
            self.unlisted = true;
            display_id != MAIN
        }
    }

    /// ScreenCaptureKit, faked: each query takes `delay` and offers `offered`.
    fn slow_content(delay: Duration, offered: &'static [u32]) -> Worker<Snapshot<()>> {
        Worker::spawn("test-content", move |_| {
            std::thread::sleep(delay);
            Ok(offered.iter().map(|&id| (id, ())).collect())
        })
    }

    /// Runs `resolve_start` with the host's heartbeat on `shared`, and
    /// returns its result, how long it took, and the longest heartbeat gap.
    fn timed_start(
        worker: &mut Worker<Snapshot<()>>,
        shared: &crate::control::SharedControl,
    ) -> (Result<(u32, ()), CaptureFailure>, Duration, Duration) {
        let start = Instant::now();
        let mut last = start;
        let mut gap = Duration::ZERO;
        let result = resolve_start(
            &mut PreferVirtual::default(),
            worker,
            STARTUP_WAIT,
            &mut || {
                let now = Instant::now();
                gap = gap.max(now - last);
                last = now;
                crate::capture::idle_heartbeat(shared, crate::clock::host_now_us() / 1000);
            },
            &mut || {},
            &|| false,
        )
        .map(|started| started.expect("it never stops"));
        let end = Instant::now();
        (result, end - start, gap.max(end - last))
    }

    fn quiet_watchdog(shared: &crate::control::SharedControl) -> bool {
        crate::supervisor::wedge_reason_at(
            shared,
            &mut crate::supervisor::Machine::new(1),
            crate::clock::host_now_us() / 1000,
        )
        .is_none()
    }

    #[test]
    fn a_10_s_query_for_both_displays_fails_the_stage_with_heartbeats_all_the_way() {
        let shared = crate::control::SharedControl::new(0, 15_000_000);
        let mut worker = slow_content(Duration::from_secs(10), &[MAIN, VIRTUAL]);
        let (result, took, gap) = timed_start(&mut worker, &shared);
        // The virtual display's bound, then the main display's (the query
        // still running is waited on, never joined by another).
        assert_eq!(result, Err(CaptureFailure::DisplayNotFound(MAIN)));
        assert!(
            took >= STARTUP_WAIT * 2 && took < STARTUP_WAIT * 2 + Duration::from_millis(500),
            "{took:?}"
        );
        assert!(gap < Duration::from_millis(500), "heartbeat gap {gap:?}");
        assert!(quiet_watchdog(&shared));
    }

    #[test]
    fn a_late_answer_for_the_virtual_display_lets_the_mirror_start() {
        // 5 s: too late for the virtual display's bound, in time for the
        // main display, which the same answer describes.
        let shared = crate::control::SharedControl::new(0, 15_000_000);
        let mut worker = slow_content(Duration::from_secs(5), &[MAIN, VIRTUAL]);
        let (result, took, gap) = timed_start(&mut worker, &shared);
        assert_eq!(result, Ok((MAIN, ())));
        assert!(took < STARTUP_WAIT * 2, "{took:?}");
        assert!(gap < Duration::from_millis(500), "heartbeat gap {gap:?}");
        assert!(quiet_watchdog(&shared));
    }

    #[test]
    fn a_prompt_answer_starts_on_the_virtual_display() {
        let shared = crate::control::SharedControl::new(0, 15_000_000);
        let mut worker = slow_content(Duration::ZERO, &[MAIN, VIRTUAL]);
        let (result, took, _) = timed_start(&mut worker, &shared);
        assert_eq!(result, Ok((VIRTUAL, ())));
        assert!(took < Duration::from_secs(1));
        // Not offered at all: the mirror after the bound.
        let mut worker = slow_content(Duration::ZERO, &[MAIN]);
        let (result, took, gap) = timed_start(&mut worker, &shared);
        assert_eq!(result, Ok((MAIN, ())));
        assert!(took >= STARTUP_WAIT && took < STARTUP_WAIT + Duration::from_secs(1));
        assert!(gap < Duration::from_millis(500), "heartbeat gap {gap:?}");
        // A permission failure is reported as it is.
        let mut worker: Worker<Snapshot<()>> =
            Worker::spawn("test-denied", |_| Err(CaptureFailure::PermissionDenied));
        let (result, _, _) = timed_start(&mut worker, &shared);
        assert_eq!(result, Err(CaptureFailure::PermissionDenied));
    }

    #[test]
    fn with_nobody_to_capture_for_nothing_starts_until_someone_comes_or_it_stops() {
        /// Someone comes at the third look.
        struct Later(u32);
        impl DisplayChoice for Later {
            fn display(&mut self, _now: Instant) -> Option<u32> {
                self.0 += 1;
                (self.0 >= 3).then_some(MAIN)
            }
            fn not_listed(&mut self, _: u32, _: Instant) -> bool {
                false
            }
        }
        let mut worker = slow_content(Duration::ZERO, &[MAIN]);
        let mut beats = 0;
        let mut start = |stopping: &dyn Fn() -> bool| {
            resolve_start(
                &mut Later(0),
                &mut worker,
                STARTUP_WAIT,
                &mut || beats += 1,
                &mut || {},
                stopping,
            )
        };
        assert_eq!(start(&|| false), Ok(Some((MAIN, ()))));
        assert_eq!(start(&|| true), Ok(None));
        assert!(beats >= 2, "it stays alive while it waits");
    }

    #[test]
    fn statuses_without_a_new_picture_publish_nothing() {
        let mut pacing = SparsePacing::new();
        let now = Instant::now();
        for status in [
            FrameStatus::Idle,
            FrameStatus::Blank,
            FrameStatus::Suspended,
            FrameStatus::Started,
            FrameStatus::Stopped,
            FrameStatus::Unknown(9),
        ] {
            assert_eq!(pacing.on_frame(status, true, now), None, "{status:?}");
        }
    }
}
