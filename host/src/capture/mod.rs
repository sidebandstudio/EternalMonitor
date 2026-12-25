//! Capture stage: produces BGRA `RawFrame`s for the encoder.
//!
//! The platform backend is DXGI Desktop Duplication on Windows ([`dxgi`]) and
//! a deterministic test pattern everywhere else ([`synthetic`], also
//! selectable on Windows with `ETERNAL_CAPTURE=synthetic`). Everything in this
//! file is portable policy: output selection, pacing, and the virtual-display
//! reconciliation that decides *what* to capture.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ffmpeg_next::frame::Video;
use parking_lot::{Condvar, Mutex};
#[cfg(any(windows, test, debug_assertions))]
use tracing::warn;
use tracing::{error, info};

use crate::control::SharedControl;
#[cfg(any(windows, test, debug_assertions))]
use crate::control::{CaptureTarget, VddStatus};
use crate::supervisor::Publisher;
#[cfg(windows)]
use crate::vdd_device::DeviceState;
use crate::vdd_settings::TextSize;

#[cfg(windows)]
pub mod dxgi;
#[cfg(target_os = "macos")]
mod mac_message;
#[cfg(target_os = "macos")]
pub(crate) mod mac_screen;
#[cfg(target_os = "macos")]
pub(crate) use mac_screen::{
    device_on_second_screen, placing_second_screen, put_device, try_second_screen_again,
};
#[cfg(target_os = "macos")]
pub use mac_screen::{
    release_at_quit as release_second_screen_at_quit, second_screen_switched,
    second_screen_switched_off, stream_stopped,
};
#[cfg(target_os = "macos")]
#[cfg(feature = "test-hooks")]
pub use mac_screen::{
    SWITCHED_OFF as SECOND_SCREEN_SWITCHED_OFF, TRIED_AGAIN as SECOND_SCREEN_TRIED_AGAIN,
};
pub mod listing;
pub mod pointer;
pub mod recovery;
pub mod rotation;
#[cfg(target_os = "macos")]
pub mod sck;
pub mod second_screen;
pub mod synthetic;
pub(crate) mod timing;

#[cfg(windows)]
pub(crate) const ACQUIRE_TIMEOUT_MS: u32 = 16;
#[cfg(windows)]
pub(crate) const FPS_WINDOW: usize = 60;

/// When the captured display is static (or a freshly-enabled extended display is still blank),
/// DXGI delivers no new frames. If a client is connected and we haven't sent anything for this
/// long, resend the last frame so the encoder emits the pending IDR and the iPad gets a sync
/// sample instead of timing out on a black screen.
pub(crate) const IDLE_KEEPALIVE: Duration = Duration::from_millis(750);

/// With nobody connected the cached picture is refreshed this often, so a new
/// viewer's first frame is at most this old even on a static desktop.
#[cfg(any(windows, test))]
pub(crate) const IDLE_REFRESH: Duration = Duration::from_secs(1);

/// What the capture loop does with a frame it acquired.
#[cfg(any(windows, target_os = "macos", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FrameUse {
    /// Read it back and hand it to the encoder.
    Publish,
    /// Read it back into the cache without encoding it.
    Cache,
}

/// 0.3.1 captured and encoded at up to 60 fps whenever the desktop changed,
/// connected or not: 29 of 35 PCs in the field encoded about 30 fps for
/// nobody, on battery-powered laptops too. With nobody watching, the loop
/// now waits before acquiring instead of acquiring and dropping frames:
/// DXGI reports a change only once, so a dropped frame left the cache stale
/// until the desktop changed again. Every acquired frame is read back. The
/// first one is published so the encoder opens before an iPad arrives.
#[cfg(any(windows, target_os = "macos", test))]
pub(crate) struct IdleGate {
    published_once: bool,
    last_refresh: Option<Instant>,
}

#[cfg(any(windows, target_os = "macos", test))]
impl IdleGate {
    pub(crate) fn new() -> Self {
        Self {
            published_once: false,
            last_refresh: None,
        }
    }

    /// How long to wait before the next acquire. Changes made meanwhile stay
    /// pending in DXGI, so the next acquire returns the latest desktop.
    #[cfg(any(windows, test))]
    pub(crate) fn wait_before_acquire(&self, watching: bool, now: Instant) -> Duration {
        match self.last_refresh {
            Some(at) if !watching && self.published_once => {
                (at + IDLE_REFRESH).saturating_duration_since(now)
            }
            _ => Duration::ZERO,
        }
    }

    pub(crate) fn on_frame(&mut self, watching: bool, now: Instant) -> FrameUse {
        self.last_refresh = Some(now);
        if watching || !self.published_once {
            self.published_once = true;
            FrameUse::Publish
        } else {
            FrameUse::Cache
        }
    }
}

/// Whether an acquired frame's desktop surface can be read back. A frame with
/// no desktop update (`LastPresentTime == 0`) only moves or reshapes the
/// pointer. Until the duplication has delivered one real image its surface is
/// blank: on Windows 11 the first frame after DuplicateOutput read back as
/// black, then became the encoder's startup keyframe and the idle cache.
#[cfg(any(windows, test))]
pub(crate) fn frame_has_image(last_present_time: i64, seen_image: bool) -> bool {
    last_present_time != 0 || seen_image
}

/// Where Windows puts the pointer on a captured output.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerPlace {
    /// Apart from the picture, as Desktop Duplication reports it.
    Apart,
    /// Windows draws it into the picture.
    InPicture,
    /// The second screen's driver can't be told (`DriverCursor::Unknown`).
    /// The pointer is handled as in 0.3.4: no pointer messages, and capture
    /// draws the reported pointer when Desktop Duplication reports it
    /// visible with an image.
    Unknown,
}

/// Where Windows puts the pointer: apart, except on the second screen,
/// where the running driver decides (`vdd_settings::running_cursor`).
/// With its hardware cursor, an image larger than its caps goes into the
/// picture; without one, every image does. Measured on the reference PC,
/// a pointer in the picture made every move a new image, and Desktop
/// Duplication kept reporting a stale position.
#[cfg(any(windows, test))]
pub(crate) fn pointer_place(
    second_screen: bool,
    driver: crate::vdd_settings::DriverCursor,
    shape: Option<(u32, u32)>,
) -> PointerPlace {
    use crate::vdd_settings::DriverCursor;
    match driver {
        _ if !second_screen => PointerPlace::Apart,
        DriverCursor::Hardware(caps) if shape.is_none_or(|size| caps.takes(size)) => {
            PointerPlace::Apart
        }
        DriverCursor::Hardware(_) | DriverCursor::Software => PointerPlace::InPicture,
        DriverCursor::Unknown => PointerPlace::Unknown,
    }
}

/// Whether capture draws the pointer into the video: for a client that
/// doesn't draw it, unless Windows already drew it there. Drawing the
/// reported pointer over Windows' own put a second, frozen pointer at the
/// stale position. Where that can't be told, as 0.3.4 did: whenever
/// Desktop Duplication reports it visible with an image, which it doesn't
/// for a pointer Windows drew in (on the reference PC's second screen
/// without the driver's cursor it reported it hidden from the first frame).
#[cfg(any(windows, test))]
pub(crate) fn composite_pointer(
    client_draws_pointer: bool,
    place: PointerPlace,
    visible: bool,
    has_shape: bool,
) -> bool {
    let drawn_elsewhere = match place {
        PointerPlace::Apart => client_draws_pointer,
        PointerPlace::InPicture => true,
        PointerPlace::Unknown => false,
    };
    !drawn_elsewhere && visible && has_shape
}

/// Whether the pointer goes apart from the video for this capture: to an
/// iPad that draws it, when Windows keeps it apart. Otherwise it stays in
/// the video, as before, and the iPad is told it is hidden.
#[cfg(any(windows, test))]
pub(crate) fn pointer_apart(client_draws_pointer: bool, place: PointerPlace) -> bool {
    client_draws_pointer && place == PointerPlace::Apart
}

/// What the capture loop does with an acquired frame.
#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Acquired {
    /// Read the image back for the encoder.
    ReadBack,
    /// Release it: there is no image yet ([`frame_has_image`]).
    Skip,
    /// Release it: only the pointer moved, and the iPad draws the pointer.
    /// The last picture still goes out as on a still desktop
    /// ([`keepalive_due`]): a moving pointer keeps the duplication from ever
    /// timing out, and without it the watchdog took the silence for a stuck
    /// capture and restarted the stream, and keyframe requests went
    /// unanswered.
    PointerOnly,
}

#[cfg(any(windows, test))]
pub(crate) fn acquired(last_present_time: i64, seen_image: bool, draws_pointer: bool) -> Acquired {
    if !frame_has_image(last_present_time, seen_image) {
        Acquired::Skip
    } else if draws_pointer && last_present_time == 0 {
        Acquired::PointerOnly
    } else {
        Acquired::ReadBack
    }
}

/// What the cached-frame rebuild for a changed pointer answer does with its
/// copy of the staging texture.
#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Redraw<E> {
    /// Copied: draw the pointer as the answer wants and keep the frame.
    Copied,
    /// A lost duplication is waiting for the loop's handler: rebuild after
    /// it, with the cache kept as it is.
    Later,
    /// The copy hit ACCESS_LOST: hand it to the loop's handler, which
    /// re-creates the duplication and keeps the cached picture.
    Lost(E),
}

/// Copies the staging texture for the rebuild (`copy`), unless a loss is
/// pending. ACCESS_LOST (`access_lost`) goes to the loop's handler as one
/// after an acquire does; any other error, such as DEVICE_REMOVED, ends
/// the capture loop so the pipeline re-creates the device.
#[cfg(any(windows, test))]
pub(crate) fn redraw_cached<E>(
    pending_loss: bool,
    copy: impl FnOnce() -> Result<(), E>,
    access_lost: impl FnOnce(&E) -> bool,
) -> Result<Redraw<E>, E> {
    if pending_loss {
        return Ok(Redraw::Later);
    }
    match copy() {
        Ok(()) => Ok(Redraw::Copied),
        Err(error) if access_lost(&error) => Ok(Redraw::Lost(error)),
        Err(error) => Err(error),
    }
}

pub(crate) fn frame_budget_for(target_fps: u32) -> Duration {
    let fps = target_fps.max(1) as u64;
    Duration::from_micros(1_000_000 / fps)
}

/// Spaces the capture loop's rounds. Windows always sleeps a little longer
/// than asked, about 0.3 ms. Counted from where each sleep ended, that made
/// 58.9 pictures a second of 60 and 115.7 of 120, and the iPad showed the
/// missing ones as small jerks. So each round is due one budget after the
/// one before was due, however late that sleep ended.
#[cfg(any(windows, test))]
#[derive(Debug, Default)]
pub(crate) struct Pace {
    due: Option<Instant>,
}

#[cfg(any(windows, test))]
impl Pace {
    /// How long to wait, `now`, at the end of a round that began at `began`.
    /// After a round that ran late by a whole budget, and after a break, the
    /// spacing starts again: nothing is caught up in a burst.
    pub(crate) fn wait(&mut self, began: Instant, now: Instant, budget: Duration) -> Duration {
        let due = self
            .due
            .map(|due| due + budget)
            .filter(|&due| due >= began)
            .unwrap_or(began + budget);
        self.due = Some(due);
        due.saturating_duration_since(now)
    }
}

/// Frame data sent downstream for encoding/transport. The pixels are shared
/// (`Arc`) so keepalive resends and the capture loop's buffer reuse never copy
/// a full frame again — the staging-texture readback is the only full-frame
/// copy left on the capture side.
#[derive(Debug, Clone)]
pub struct RawFrame {
    pub frame_number: u64,
    pub timestamp: Instant,
    /// `height` rows of `width * 4` bytes, then [`FRAME_PADDING`] more when
    /// made by [`frame_buffer`], as capture's are.
    pub data: Arc<Vec<u8>>,
    pub width: u32,
    pub height: u32,
    /// A picture capture already had, sent again because the desktop gave
    /// no new one: the keepalive, a keyframe request's resend, the cached
    /// picture redrawn with or without the pointer, or a resend during
    /// duplication recovery. Also a mirror's start picture read through GDI
    /// (see `StartPicture`): no new picture is due after it either.
    pub cached: bool,
    /// ScreenCaptureKit's own buffer, for the direct VideoToolbox encoder
    /// to take without a copy. `data` is empty when this is set.
    #[cfg(target_os = "macos")]
    pub surface: Option<sck::Surface>,
}

/// Readable bytes after a frame's last row: FFmpeg's
/// `AV_INPUT_BUFFER_PADDING_SIZE`. swscale can read that far past the end
/// of the capture buffer it converts in place.
pub const FRAME_PADDING: usize = 64;

/// A zeroed buffer for `frame_bytes` of pixels and [`FRAME_PADDING`].
pub fn frame_buffer(frame_bytes: usize) -> Vec<u8> {
    vec![0u8; frame_bytes + FRAME_PADDING]
}

/// Latest-wins handoff from capture to encoder: a 1-deep mailbox. Publishing
/// displaces an unconsumed older frame, so the encoder always works on the
/// freshest picture instead of draining a backlog (the old 4-deep channel
/// could queue ~67ms of latency under load). Encoded output downstream still
/// uses a lossless channel — dropping an ENCODED P-frame corrupts the GOP,
/// dropping an unencoded capture frame just skips a tick.
pub struct FrameSlot {
    inner: Arc<SlotInner>,
}

struct SlotInner {
    state: Mutex<SlotState>,
    condvar: Condvar,
    /// For [`FrameSlot::next_ahead`].
    ahead: Condvar,
    /// Runs after [`FrameSlot::take_within`] took a frame and let go of the
    /// mailbox, where a taker can be descheduled.
    #[cfg(test)]
    after_take: Mutex<Option<Box<dyn FnMut() + Send>>>,
}

#[derive(Default)]
struct SlotState {
    frame: Option<RawFrame>,
    closed: bool,
    ahead: AheadState,
}

/// The next frame is converted while the encoder has the one before (see
/// `encoder::ahead`). Whoever takes a frame gets the newest as before: the
/// converted one only if no newer came, or if its conversion was still going
/// on, which takes no longer than converting the newer one then would.
#[derive(Default)]
struct AheadState {
    /// Where the next frame goes, once [`FrameSlot::convert_ahead`] asked.
    into: Option<Video>,
    converting: bool,
    /// Someone waits in a take: a frame that comes now goes to them as it is.
    taking: bool,
    /// The converted frame, until it is taken or a newer one comes.
    ready: Option<RawFrame>,
    done: Option<Converted>,
    ended: bool,
}

/// What came of converting a frame ahead.
pub(crate) struct Converted {
    pub(crate) picture: Video,
    /// Number and time of the frame, unless it could not be converted.
    pub(crate) of: Option<(u64, Instant)>,
    pub(crate) took: Duration,
}

impl SlotState {
    fn take(&mut self) -> Option<RawFrame> {
        if self.ahead.converting {
            return None;
        }
        self.ahead.ready.take().or_else(|| self.frame.take())
    }
}

impl FrameSlot {
    fn new() -> Self {
        Self {
            inner: Arc::new(SlotInner {
                state: Mutex::new(SlotState::default()),
                condvar: Condvar::new(),
                ahead: Condvar::new(),
                #[cfg(test)]
                after_take: Mutex::new(None),
            }),
        }
    }

    pub(crate) fn handle(&self) -> FrameSlot {
        FrameSlot {
            inner: Arc::clone(&self.inner),
        }
    }

    pub fn publish(&self, frame: RawFrame) {
        let mut state = self.inner.state.lock();
        state.frame = Some(frame); // displaces any unconsumed frame
        if state.ahead.into.is_some() {
            self.inner.ahead.notify_one();
        }
        if !state.ahead.taking {
            state.ahead.ready = None;
        }
        self.inner.condvar.notify_one();
    }

    pub fn close(&self) {
        let mut state = self.inner.state.lock();
        state.closed = true;
        self.inner.condvar.notify_all();
    }

    /// The next frame may be converted into `picture`, one of its format and
    /// size, until someone takes a frame.
    pub(crate) fn convert_ahead(&self, picture: Video) {
        let mut state = self.inner.state.lock();
        state.ahead.done = None;
        state.ahead.into = Some(picture);
        self.inner.ahead.notify_one();
    }

    /// After a take: the picture given to [`Self::convert_ahead`].
    pub(crate) fn converted(&self) -> Option<Converted> {
        self.inner.state.lock().ahead.done.take()
    }

    /// For the thread that converts: the next frame and where it goes, or
    /// `None` when it is over. [`Self::finish_ahead`] must follow.
    pub(crate) fn next_ahead(&self) -> Option<(RawFrame, Video)> {
        let mut state = self.inner.state.lock();
        loop {
            if state.ahead.ended {
                return None;
            }
            if state.ahead.into.is_some() {
                if let Some(frame) = state.frame.take() {
                    state.ahead.converting = true;
                    let into = state.ahead.into.take().expect("checked above");
                    return Some((frame, into));
                }
            }
            self.inner.ahead.wait(&mut state);
        }
    }

    pub(crate) fn finish_ahead(&self, frame: RawFrame, converted: Converted) {
        let mut state = self.inner.state.lock();
        state.ahead.converting = false;
        state.ahead.done = Some(converted);
        if state.ahead.taking || state.frame.is_none() {
            state.ahead.ready = Some(frame);
        }
        self.inner.condvar.notify_one();
    }

    pub(crate) fn end_ahead(&self) {
        self.inner.state.lock().ahead.ended = true;
        self.inner.ahead.notify_one();
    }

    /// Someone takes a frame: only what is being converted already goes on.
    fn taking(state: &mut SlotState) {
        state.ahead.taking = true;
        if let Some(picture) = state.ahead.into.take() {
            state.ahead.done = Some(Converted {
                picture,
                of: None,
                took: Duration::ZERO,
            });
        }
    }

    /// Blocks until a frame is available or the producer closed the slot.
    pub fn blocking_take(&self) -> Option<RawFrame> {
        let mut state = self.inner.state.lock();
        Self::taking(&mut state);
        let taken = loop {
            if let Some(frame) = state.take() {
                break Some(frame);
            }
            if state.closed && !state.ahead.converting {
                break None;
            }
            self.inner.condvar.wait(&mut state);
        };
        state.ahead.taking = false;
        taken
    }

    /// As [`Self::blocking_take`], but gives up after `timeout`. A frame
    /// taken replaces `kept`, a frame the caller still holds: `kept` is let
    /// go under the mailbox lock before the frame leaves it, so capture,
    /// which recycles a few buffers, never finds them all held at once.
    pub fn take_within(&self, timeout: Duration, kept: &mut Option<RawFrame>) -> Taken {
        let deadline = Instant::now() + timeout;
        let taken = {
            let mut state = self.inner.state.lock();
            Self::taking(&mut state);
            let mut timed_out = false;
            let taken = loop {
                if state.ahead.converting {
                    self.inner.condvar.wait(&mut state);
                    continue;
                }
                if let Some(frame) = state.take() {
                    *kept = None;
                    break Taken::Frame(frame);
                }
                if state.closed {
                    break Taken::Closed;
                }
                if timed_out {
                    break Taken::Nothing;
                }
                timed_out = self
                    .inner
                    .condvar
                    .wait_until(&mut state, deadline)
                    .timed_out();
            };
            state.ahead.taking = false;
            taken
        };
        #[cfg(test)]
        if matches!(taken, Taken::Frame(_)) {
            if let Some(hook) = self.inner.after_take.lock().as_mut() {
                hook();
            }
        }
        taken
    }

    #[cfg(test)]
    pub(crate) fn converted_one(&self) -> bool {
        let state = self.inner.state.lock();
        state.ahead.done.is_some() && !state.ahead.converting
    }

    #[cfg(test)]
    pub(crate) fn is_waited_for(&self) -> bool {
        self.inner.state.lock().ahead.taking
    }

    #[cfg(test)]
    pub(crate) fn after_take(&self, hook: impl FnMut() + Send + 'static) {
        *self.inner.after_take.lock() = Some(Box::new(hook));
    }
}

/// What [`FrameSlot::take_within`] found.
#[derive(Debug)]
pub enum Taken {
    Frame(RawFrame),
    /// No frame arrived in time.
    Nothing,
    Closed,
}

/// Stamp a watchdog heartbeat (ms on the process clock).
pub(crate) fn heartbeat(atomic: &std::sync::atomic::AtomicU64) {
    atomic.store(
        crate::clock::host_now_us() / 1000,
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// A desktop-attached display output discovered via DXGI, usable as a capture source.
#[derive(Debug, Clone)]
pub struct OutputInfo {
    pub adapter_index: u32,
    pub output_index: u32,
    pub device_name: String,
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub is_primary: bool,
    pub adapter_name: String,
    /// The adapter's LUID. Ordinals change when an adapter comes or goes;
    /// the LUID stays until the adapter is restarted.
    pub adapter_id: crate::gpu_preference::AdapterId,
}

/// Resolve which output (index into `outputs`) the capture loop should duplicate for
/// `target`. `PrimaryAuto` picks the (0,0) output, else the first attached. `Output(name)`
/// matches the `DeviceName`, falling back to the primary (with a warning) when not found —
/// e.g. the virtual display driver was disabled. Returns `None` only when `outputs` is empty.
#[cfg(any(windows, test))]
pub(crate) fn resolve_target(
    outputs: &[OutputInfo],
    target: &crate::control::CaptureTarget,
) -> Option<usize> {
    use crate::control::CaptureTarget;

    if outputs.is_empty() {
        return None;
    }
    let primary = outputs.iter().position(|o| o.is_primary).unwrap_or(0);
    match target {
        // VirtualExtended is reconciled into an Output(name) before resolution; treat any
        // leftover as primary defensively.
        CaptureTarget::PrimaryAuto | CaptureTarget::VirtualExtended => Some(primary),
        CaptureTarget::Output(name) => match outputs.iter().position(|o| &o.device_name == name) {
            Some(i) => Some(i),
            None => {
                tracing::warn!(
                    requested = %name,
                    "Requested capture display not found (driver disabled/removed?) — \
                     falling back to the primary output"
                );
                Some(primary)
            }
        },
    }
}

/// After the duplication was lost: whether `target` now resolves to another
/// output than `current`, the one being duplicated, by device name and
/// adapter LUID. A display unplugged or back, a dock or a driver restart
/// also surface as a lost duplication. Re-creating it on the same output
/// kept capturing the primary display after the chosen one came back, or an
/// output of an adapter that had gone; the stage opens the target afresh.
///
/// It looks the target up as [`resolve_target`] does, without its warning:
/// it runs at every loss while the chosen display is missing.
#[cfg(any(windows, test))]
pub(crate) fn target_moved(
    outputs: &[OutputInfo],
    target: &crate::control::CaptureTarget,
    current: &OutputInfo,
) -> bool {
    use crate::control::CaptureTarget;
    let primary = || outputs.iter().find(|o| o.is_primary).or(outputs.first());
    let wanted = match target {
        CaptureTarget::Output(name) => outputs
            .iter()
            .find(|o| &o.device_name == name)
            .or_else(primary),
        CaptureTarget::PrimaryAuto | CaptureTarget::VirtualExtended => primary(),
    };
    wanted.is_none_or(|output| {
        output.device_name != current.device_name || output.adapter_id != current.adapter_id
    })
}

/// How long to wait for the virtual display to attach after enabling its driver. Overridable
/// via `ETERNAL_VDD_TIMEOUT_SECS`, or within 30–60 s by the update manifest. The iPad mirrors
/// meanwhile, so a longer wait costs the user nothing; it was 10 s while the iPad gave up 10 s
/// after connecting, and on some PCs the display attaches only after that.
#[cfg(any(windows, test))]
const VDD_ATTACH_TIMEOUT_DEFAULT_SECS: u64 = 30;
#[cfg(any(windows, test, debug_assertions))]
const VDD_POLL_INTERVAL: Duration = Duration::from_millis(120);

#[cfg(any(windows, test, debug_assertions))]
enum AttachResult {
    Attached(OutputInfo),
    TimedOut,
    /// The driver runs, but Windows added no monitor for it, and won't.
    NoMonitor,
    Cancelled,
}

/// Polling remains bounded even while startup heartbeats keep the watchdog alive.
/// A cancelled generation returns before inspecting or changing display state.
#[cfg(any(windows, test, debug_assertions))]
fn wait_for_virtual_output(
    before: &[String],
    timeout: Duration,
    mut poll: impl FnMut() -> Option<Vec<OutputInfo>>,
    mut now: impl FnMut() -> Instant,
    mut wait: impl FnMut(Duration),
    mut no_monitor: impl FnMut() -> bool,
) -> AttachResult {
    let deadline = now() + timeout;
    loop {
        let Some(outputs) = poll() else {
            return AttachResult::Cancelled;
        };
        if let Some(chosen) = pick_new_virtual_output(before, &outputs) {
            return AttachResult::Attached(chosen.clone());
        }
        if now() >= deadline {
            return AttachResult::TimedOut;
        }
        if no_monitor() {
            return AttachResult::NoMonitor;
        }
        wait(VDD_POLL_INTERVAL);
    }
}

/// These timestamps measure stage liveness, not produced video. During the
/// bounded driver attach wait, neither capture nor encode can produce a frame.
#[cfg(any(windows, target_os = "macos", test))]
fn startup_heartbeat(shared: &SharedControl, now_ms: u64) {
    use std::sync::atomic::Ordering;
    shared.hb_capture_loop_ms.store(now_ms, Ordering::Relaxed);
    shared.hb_capture_frame_ms.store(now_ms, Ordering::Relaxed);
    shared.hb_encode_frame_ms.store(now_ms, Ordering::Relaxed);
}

/// Nobody is watching, so nothing is captured or encoded on purpose. The
/// frame and encode timestamps must stay current anyway: the watchdog read
/// the idle time as a wedge the moment a viewer arrived ("no captured frame
/// for 17458ms with a client connected", or "encoder silent while capture
/// advances" right after the first keepalive) and restarted the pipeline
/// under the new viewer. 0.3.1 had the same race on a static desktop.
#[cfg(any(windows, target_os = "macos", test))]
pub(crate) fn idle_heartbeat(shared: &SharedControl, now_ms: u64) {
    startup_heartbeat(shared, now_ms);
}

/// One poll while waiting to re-create a lost duplication. Returns whether
/// the viewer's last picture is due to be resent. With nobody watching the
/// idle heartbeats continue: recovery can take seconds, and a viewer that
/// arrived between polls was otherwise taken for a wedge ("no captured frame
/// for 6000ms with a client connected").
#[cfg(any(windows, test))]
pub(crate) fn recovery_poll(shared: &SharedControl, now_ms: u64, since_send: Duration) -> bool {
    if !shared.client_connected() {
        idle_heartbeat(shared, now_ms);
        return false;
    }
    shared
        .hb_capture_loop_ms
        .store(now_ms, std::sync::atomic::Ordering::Relaxed);
    since_send >= IDLE_KEEPALIVE
}

#[cfg(any(windows, test, debug_assertions))]
fn capture_is_current(shared: &SharedControl, generation: u64) -> bool {
    shared.running.load(std::sync::atomic::Ordering::SeqCst)
        && crate::supervisor::generation_is_current(generation)
}

#[cfg(windows)]
const VDD_SETTINGS_PATH: &str = r"C:\VirtualDisplayDriver\vdd_settings.xml";

/// In the app data folder: the graphics card this host last named in the
/// driver's settings file.
#[cfg(windows)]
const VDD_PIN_RECORD: &str = "vdd-pin.txt";

/// What the host asked the driver for before an enable: the graphics card
/// (or why none). The modes it wrote are in `SharedControl::vdd_prepared`.
#[cfg(windows)]
struct VddRequest {
    pin: Result<String, &'static str>,
    /// The adapters' LUIDs before the Enable, to find the driver's own.
    before: Vec<u64>,
    /// The driver's start before the Enable, if it was running, and what
    /// an Enable that starts it gives Windows for the pointer, from the
    /// file it reads (see `vdd_settings::record_after_enable`).
    instance: crate::vdd_settings::DriverRun,
    settings: Option<String>,
    cursor: crate::vdd_settings::DriverCursor,
    /// The driver's own log for this start: `on` when a Windows 10 start's
    /// whole-file write turned it on, `not_written` when that start left
    /// the file to the user's modes or could not write it, else `off`.
    driver_log: &'static str,
}

/// Before each enable: name the main screen's graphics card for the driver
/// to render on, and, when the user wants it, the iPad's modes, or a
/// 1920x1080 default while the iPad's size is not known. Without a
/// name the driver renders on the card with the most memory. In 0.3.1
/// diagnostics no Intel + NVIDIA laptop got the second screen; that card
/// choice is a suspect, not a confirmed cause. Failure is non-fatal — the
/// driver's built-in choices apply. Returns the card asked for, or why none.
/// `driver_log` (Windows 10 only): the whole-file write also turns the
/// driver's own log on (`crate::vdd_driver_log`).
#[cfg(windows)]
fn prepare_vdd_settings(
    shared: &SharedControl,
    outputs: &[OutputInfo],
    driver_log: bool,
) -> VddRequest {
    let main_screen = outputs
        .iter()
        .find(|output| output.is_primary)
        .map(|output| output.adapter_name.as_str());
    let adapters = crate::vdd_snapshot::adapters();
    let before = adapters.iter().map(|adapter| adapter.luid).collect();
    // The virtual display's own adapter, listed while it is on, is not a card.
    let cards = crate::vdd_snapshot::render_adapters(&adapters, &crate::vdd_snapshot::targets());
    let wanted = crate::vdd_settings::gpu_to_pin(main_screen, &cards);
    if let Err(reason) = wanted {
        info!(
            reason,
            main_screen, "Leaving the virtual display's graphics card to the driver"
        );
    }
    let gpu = wanted.ok();
    let record = crate::settings::app_data_dir().map(|dir| dir.join(VDD_PIN_RECORD));
    let path = std::path::Path::new(VDD_SETTINGS_PATH);
    // Change the card only where this host may replace the name.
    let owned = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(crate::vdd_settings::driver_owned))
        .unwrap_or(false);
    *shared.vdd_prepared.lock() = None;
    let mut logged = if driver_log { "not_written" } else { "off" };
    let applied = match &record {
        None => Err(std::io::Error::other("no app data folder")),
        Some(record) if crate::settings::SettingsFile::load().vdd_match_resolution => {
            let written = write_modes(shared, path, record, owned, gpu, driver_log);
            match &written {
                Ok(_) => {
                    if driver_log {
                        logged = "on";
                    }
                    log_written_modes(shared);
                }
                Err(error) => warn!(
                    %error,
                    "Could not write vdd_settings.xml — the modes the driver has apply"
                ),
            }
            written
        }
        // The modes in the file are the user's: change only the card.
        Some(record) => crate::vdd_settings::apply_pin(path, record, owned, gpu),
    };
    match &applied {
        Ok(crate::vdd_settings::PinOutcome::Named) => info!(
            gpu,
            "Pointed the virtual display at the main screen's graphics card"
        ),
        Ok(crate::vdd_settings::PinOutcome::Reset) => {
            info!("Took back the graphics card this host named for the virtual display")
        }
        Ok(crate::vdd_settings::PinOutcome::Kept(reason)) => {
            info!(
                reason,
                gpu, "Left the graphics card named in vdd_settings.xml"
            )
        }
        Ok(crate::vdd_settings::PinOutcome::Unchanged) => {}
        Err(error) if gpu.is_some() => {
            warn!(%error, gpu, "Left vdd_settings.xml as it is; the driver chooses the graphics card")
        }
        Err(_) => {}
    }
    // The driver reads this file when it starts; a driver already running
    // keeps what it read then.
    let settings = std::fs::read_to_string(path).ok();
    let reads_cursor = owned
        || crate::vdd_settings::driver_version()
            .is_some_and(|version| crate::vdd_settings::driver_reads_cursor(&version));
    let overridden = crate::vdd_settings::registry_overrides_cursor();
    let cursor =
        crate::vdd_settings::starting_cursor(settings.as_deref(), reads_cursor, overridden);
    let instance = crate::vdd_device::run_state();
    info!(
        ?instance,
        reads_cursor,
        overridden,
        ?cursor,
        "The virtual display's pointer settings"
    );
    VddRequest {
        driver_log: logged,
        pin: crate::vdd_settings::pin_result(wanted, &applied),
        before,
        instance,
        settings,
        cursor,
    }
}

/// The modes just written, for the log. The lock is let go first:
/// [`wanted_vdd`] takes it too, and a thread that holds it would wait for
/// itself.
#[cfg(any(windows, test))]
fn log_written_modes(shared: &SharedControl) {
    let prepared = shared.vdd_prepared.lock().clone();
    let modes = prepared.map(|written| written.modes);
    let requested = wanted_vdd(shared);
    info!(
        ?modes,
        ?requested,
        "Wrote virtual display mode list for the connected client"
    );
}

/// Write the connected iPad's modes for the driver, every size both ways up,
/// and keep them as [`SharedControl::vdd_prepared`].
#[cfg(any(windows, test))]
fn write_modes(
    shared: &SharedControl,
    path: &std::path::Path,
    record: &std::path::Path,
    owned: bool,
    gpu: Option<&str>,
    driver_log: bool,
) -> std::io::Result<crate::vdd_settings::PinOutcome> {
    let (device, modes) = connected_vdd_modes(shared).unwrap_or_else(|| {
        (
            0,
            turned_modes(shared, crate::vdd_settings::default_modes()),
        )
    });
    let settled = wanted_among(shared, device, &modes).map(|wanted| wanted.mode);
    let modes = crate::vdd_settings::both_ways(modes);
    let written =
        crate::vdd_settings::write_with_pin_logged(path, record, owned, &modes, gpu, driver_log)?;
    *shared.vdd_prepared.lock() = Some(PreparedModes {
        device,
        modes,
        settled,
    });
    Ok(written)
}

/// What the running driver does with the pointer, from the record of its
/// start (`vdd_settings::running_cursor`).
#[cfg(windows)]
pub(crate) fn running_driver_cursor(shared: &SharedControl) -> crate::vdd_settings::DriverCursor {
    let record = shared.vdd_cursor.lock().record();
    let running = crate::vdd_device::run_state();
    let cursor = crate::vdd_settings::running_cursor(record.as_ref(), running);
    info!(
        recorded = record.is_some(),
        ?running,
        settings_sha256 = record
            .as_ref()
            .map_or("", |record| record.settings_sha256.as_str()),
        ?cursor,
        "The running virtual display's pointer"
    );
    cursor
}

/// The mode list written for the second screen before its Enable, every size
/// both ways up, and the iPad it was written for (0 when none was connected
/// or it sent no id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedModes {
    pub device: u64,
    pub modes: Vec<crate::vdd_settings::VddMode>,
    /// The mode the display was last settled on, or starts at: the size
    /// chosen for that iPad, the way up picked then, or the one it was left
    /// at where Windows refused that.
    pub settled: Option<crate::vdd_settings::VddMode>,
}

/// The connected iPad's id and the second screen modes offered for it,
/// standing the way picked in Settings.
pub fn connected_vdd_modes(
    shared: &SharedControl,
) -> Option<(u64, Vec<crate::vdd_settings::VddMode>)> {
    let info = shared.session.lock().client_info()?;
    #[cfg(target_os = "macos")]
    if shared.this_mac {
        let modes = mac_screen::modes_for(mac_screen::screen_of(&info), None);
        return Some((info.device_id, modes));
    }
    let modes =
        crate::vdd_settings::modes_for_client(info.screen_px.0, info.screen_px.1, info.refresh_hz);
    Some((info.device_id, turned_modes(shared, modes)))
}

/// `modes` standing the way picked in Settings (`vdd_settings::turned`).
fn turned_modes(
    shared: &SharedControl,
    modes: Vec<crate::vdd_settings::VddMode>,
) -> Vec<crate::vdd_settings::VddMode> {
    crate::vdd_settings::turned(modes, *shared.vdd_orientation.lock())
}

/// The scale the second screen should have in Windows, with its mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scale {
    /// Whatever Windows has.
    Leave,
    /// A text size at the iPad's own pixels.
    Text(TextSize),
    /// Bigger text on the Duo's outer screen, as large as it was before the
    /// text sizes were scales, where Windows offers that.
    DuoBigger,
    /// In percent, as chosen in Windows' display settings.
    Percent(u32),
}

impl Scale {
    /// For a text size: without it, the smaller size does.
    pub fn is_text(self) -> bool {
        matches!(self, Self::Text(_) | Self::DuoBigger)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub mode: crate::vdd_settings::VddMode,
    pub scale: Scale,
}

/// The mode the second screen should have now: the connected iPad's latest
/// choice, or the size it starts at, among the modes written for the driver,
/// or the first of them, the way up picked. None when this host left the
/// modes to the driver.
pub(crate) fn wanted_vdd(shared: &SharedControl) -> Option<crate::vdd_settings::VddMode> {
    wanted_with_scale(shared).map(|wanted| wanted.mode)
}

/// [`wanted_vdd`] and Windows' scale there.
pub(crate) fn wanted_with_scale(shared: &SharedControl) -> Option<Wanted> {
    // The connected iPad's modes; the written ones when none is connected.
    let prepared = shared
        .vdd_prepared
        .lock()
        .as_ref()
        .map(|p| p.modes.clone())?;
    match connected_vdd_modes(shared) {
        Some((device, modes)) => wanted_among(shared, device, &modes),
        None => wanted_among(shared, 0, &prepared),
    }
}

/// What the iPad `device` gets among its `modes`. A text size is the iPad's
/// own pixels with a scale in Windows, where this PC can do that
/// (`crate::sharp_text`), otherwise a smaller size the iPad enlarges.
pub(crate) fn wanted_among(
    shared: &SharedControl,
    device: u64,
    modes: &[crate::vdd_settings::VddMode],
) -> Option<Wanted> {
    use crate::vdd_settings::{requested_mode, sizes, text_sizes, Pick};
    let with = |chosen, scale| requested_mode(modes, chosen).map(|mode| Wanted { mode, scale });
    if !shared.sharp_text.is_on() {
        let chosen = shared.vdd_resolutions.lock().size_for(device, modes);
        return with(chosen, Scale::Leave);
    }
    let own = sizes(modes).first().copied()?;
    let pick = shared.vdd_resolutions.lock().pick(device, modes);
    match pick {
        None => with(None, Scale::Leave),
        Some(Pick::Exact(size)) => with(Some(size), Scale::Leave),
        Some(Pick::Scale(percent)) => with(None, Scale::Percent(percent)),
        Some(Pick::Text(text)) if crate::sharp_text::fits(shared, own) => {
            with(None, Scale::Text(text))
        }
        Some(Pick::DuoBigger) if crate::sharp_text::fits(shared, own) => {
            with(None, Scale::DuoBigger)
        }
        Some(pick) => {
            let text = match pick {
                Pick::Text(text) => text,
                _ => TextSize::Bigger,
            };
            let smaller = text_sizes(&sizes(modes)).map(|sizes| sizes[text as usize]);
            with(smaller, Scale::Leave)
        }
    }
}

/// Whether the second screen stands upright: as it is while it is on, else
/// as its next start brings it up.
pub fn stands_upright(shared: &SharedControl) -> bool {
    live_size(shared).map_or_else(
        || *shared.vdd_orientation.lock() == crate::vdd_settings::Orientation::Portrait,
        |(width, height)| height > width,
    )
}

/// The second screen's size while it is on.
fn live_size(shared: &SharedControl) -> Option<(u32, u32)> {
    let on = second_screen_is_on(shared);
    on.then(|| shared.vdd_live.lock().size).flatten()
}

/// The app's Resolution choice for the connected iPad.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionMenu {
    /// The sizes it lists, the panel's own first.
    pub sizes: Vec<(u32, u32)>,
    /// The one it shows as chosen: the size the second screen is at.
    pub current: (u32, u32),
    /// The size saved for the iPad, which the next start asks for.
    pub saved: (u32, u32),
    /// The size the second screen is at when the iPad's list lacks it
    /// (set in Windows' display settings, or a choice the driver refused):
    /// listed last, shown, not offered.
    pub odd: Option<(u32, u32)>,
    /// The text size it looks like now, the nearest of the three. None when
    /// there aren't three.
    pub text: Option<TextSize>,
    /// The text size saved for the iPad, if one of the three.
    pub saved_text: Option<TextSize>,
    /// Windows' scale of the second screen in percent, where the app sets it.
    pub scale: Option<u32>,
}

/// What a click on an entry of [`ResolutionMenu`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    /// The saved size, which the display is at, or the size the display is
    /// at that the list lacks (shown, not offered): nothing.
    Nothing,
    /// A size the list offers: saved and set, also the saved size while
    /// the display is at another.
    Choose((u32, u32)),
}

impl ResolutionMenu {
    pub fn click(&self, clicked: (u32, u32)) -> Click {
        if (clicked == self.saved && clicked == self.current) || Some(clicked) == self.odd {
            Click::Nothing
        } else {
            Click::Choose(clicked)
        }
    }

    /// [`crate::vdd_settings::text_sizes`] among the sizes offered.
    pub fn text_sizes(&self) -> Option<[(u32, u32); 3]> {
        let offered = self.sizes.len() - usize::from(self.odd.is_some());
        crate::vdd_settings::text_sizes(&self.sizes[..offered])
    }

    /// How much larger everything on it is than at the iPad's own pixels.
    pub fn zoom(&self) -> f32 {
        let own = self.sizes.first().map_or(1, |size| size.0);
        let scale = self.scale.unwrap_or(100) as f32 / 100.0;
        own as f32 / self.current.0.max(1) as f32 * scale
    }
}

/// [`ResolutionMenu`] while an iPad is connected. It shows the size the
/// second screen is at while it is on, so a size the driver refused is not
/// shown as if set (and is listed if it isn't already); otherwise the size
/// the next start asks for.
pub fn vdd_resolution_menu(shared: &SharedControl) -> Option<ResolutionMenu> {
    let (device, modes) = connected_vdd_modes(shared)?;
    let mut sizes = crate::vdd_settings::sizes(&modes);
    let texts = crate::vdd_settings::text_sizes(&sizes);
    let wanted = wanted_among(shared, device, &modes)?;
    let saved = (wanted.mode.width, wanted.mode.height);
    let live = live_size(shared);
    let current = live.unwrap_or(saved);
    let odd = (!sizes.contains(&current)).then_some(current);
    let by_size = |size| {
        let at = texts?.iter().position(|text| *text == size)?;
        Some(TextSize::ALL[at])
    };
    // The one of the three that shows about as much.
    let nearest = |size: (u32, u32)| {
        let off = |text: (u32, u32)| {
            let wide = |(width, height): (u32, u32)| f64::from(width.max(height));
            (wide(size) / wide(text)).ln().abs()
        };
        let texts = texts?.into_iter().zip(TextSize::ALL);
        let nearest = texts.min_by(|a, b| off(a.0).total_cmp(&off(b.0)));
        nearest.map(|(_, text)| text)
    };
    let saved_text = match wanted.scale {
        Scale::Leave => by_size(saved),
        Scale::Text(text) => texts.map(|_| text),
        Scale::DuoBigger => texts.map(|_| TextSize::Bigger),
        Scale::Percent(_) => None,
    };
    let scaled = live.and_then(|size| shared.vdd_live.lock().scale.filter(|s| s.size == size));
    let text = match scaled {
        Some(scaled) if sizes.first() == Some(&current) => texts.map(|_| scaled.text()),
        _ if live.is_none() => saved_text.or_else(|| nearest(saved)),
        _ => nearest(current),
    };
    sizes.extend(odd);
    Some(ResolutionMenu {
        sizes,
        current,
        saved,
        odd,
        text,
        saved_text,
        scale: scaled.map(|scaled| scaled.now),
    })
}

fn second_screen_is_on(shared: &SharedControl) -> bool {
    #[cfg(target_os = "macos")]
    if let crate::virtual_display::SecondScreenStatus::Active(_) = *shared.mac_second_screen.lock()
    {
        return true;
    }
    shared.vdd_output.lock().is_some()
}

/// A click on `clicked` in the app's Resolution choice (see [`Click`]).
pub fn click_vdd_resolution(shared: &SharedControl, clicked: (u32, u32)) {
    let Some(menu) = vdd_resolution_menu(shared) else {
        return;
    };
    match menu.click(clicked) {
        Click::Nothing => {}
        Click::Choose(size) => choose_vdd_resolution(shared, size),
    }
}

/// A text size picked for the connected iPad: in the window, on the iPad or
/// by an agent.
pub fn pick_text_size(shared: &SharedControl, text: TextSize) {
    if !shared.sharp_text.is_on() {
        let sizes = vdd_resolution_menu(shared).and_then(|menu| menu.text_sizes());
        if let Some(sizes) = sizes {
            click_vdd_resolution(shared, sizes[text as usize]);
        }
        return;
    }
    let Some((device, modes)) = connected_vdd_modes(shared) else {
        return;
    };
    {
        let mut memory = shared.vdd_resolutions.lock();
        if memory.choose_text(device, &modes, text) {
            memory.save();
            info!(?text, "Second screen text size for this iPad");
        }
    }
    if let Some(own) = modes.first() {
        shared.sharp_text.picked((own.width, own.height));
    }
    second_screen::settle_again(shared);
}

/// What a start does with a second screen still on from before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reuse {
    /// Capture it as it is: the iPad and size it was last settled for, or
    /// modes this host didn't write.
    Keep,
    /// Another iPad, choice or way up the loaded modes serve: settle it again
    /// on what is wanted, read once the settle is claimed, then capture it.
    Settle,
    /// The loaded modes lack a size this connection needs: the driver reads
    /// them when it starts, so turn it off and on.
    Restart,
}

/// The second screen was settled on `mode` for the connected iPad, on the
/// modes written for the driver: a reuse keeps it only for that iPad and
/// size.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn note_settled_for(shared: &SharedControl, mode: Option<crate::vdd_settings::VddMode>) {
    let Some(device) = shared
        .session
        .lock()
        .client_info()
        .map(|info| info.device_id)
    else {
        return;
    };
    if let Some(prepared) = shared.vdd_prepared.lock().as_mut() {
        prepared.device = device;
        prepared.settled = mode;
    }
}

/// What a start does with the second screen still on. The driver is turned
/// off and on only when the modes it loaded lack a size this connection
/// needs: the iPad's own, or its saved choice. They have both ways up. A
/// refresh rate or a shorter list alone keeps the display. Kept for the iPad
/// and size it was last settled for; otherwise settled again.
pub(crate) fn reuse_vdd(shared: &SharedControl) -> Reuse {
    let Some(prepared) = shared.vdd_prepared.lock().clone() else {
        return Reuse::Keep;
    };
    let Some((device, modes)) = connected_vdd_modes(shared) else {
        return Reuse::Keep;
    };
    let wanted = wanted_vdd(shared);
    let loaded = crate::vdd_settings::sizes(&prepared.modes);
    let size = |mode: &crate::vdd_settings::VddMode| (mode.width, mode.height);
    let needed = modes.first().into_iter().chain(&wanted);
    if needed.map(size).any(|size| !loaded.contains(&size)) {
        return Reuse::Restart;
    }
    let same_scale = second_screen::scale::stands(shared);
    if device == prepared.device
        && wanted.as_ref().map(size) == prepared.settled.as_ref().map(size)
        && same_scale
    {
        Reuse::Keep
    } else {
        Reuse::Settle
    }
}

/// The second screen's size chosen in the app for the connected iPad:
/// saved for it, then the second screen settled again by the thread that
/// turns it on, which sets the saved choice if Windows has it at another.
pub fn choose_vdd_resolution(shared: &SharedControl, size: (u32, u32)) {
    let Some((device, modes)) = connected_vdd_modes(shared) else {
        return;
    };
    {
        let mut memory = shared.vdd_resolutions.lock();
        let changed = if shared.sharp_text.is_on() {
            memory.choose_exact(device, &modes, size)
        } else {
            memory.choose(device, &modes, size)
        };
        if changed {
            memory.save();
            info!(
                size = %format!("{}x{}", size.0, size.1),
                "Second screen resolution for this iPad"
            );
        }
    }
    // On a Mac the display's owner sees the choice by itself.
    #[cfg(target_os = "macos")]
    if shared.this_mac {
        return;
    }
    second_screen::settle_again(shared);
}

/// The second screen as last seen: the size the app shows.
#[derive(Debug, Default)]
pub struct VddLive {
    /// The second screen's size as last seen.
    pub size: Option<(u32, u32)>,
    /// Windows' scale of it as last seen.
    pub(crate) scale: Option<second_screen::scale::Live>,
    /// How the app set that scale.
    pub(crate) held: second_screen::scale::Held,
    /// The mode Windows doesn't run at its refresh rate. It isn't asked for
    /// that rate again until the app starts anew.
    #[cfg_attr(not(windows), allow(dead_code))]
    refused_rate: Option<crate::vdd_settings::VddMode>,
}

/// A frame of `size` goes to the encoder. False once the pipeline is over:
/// reading it back can wait on the driver until then, and its size is not
/// the next stream's.
fn note_frame(publisher: Publisher, (width, height): (u32, u32)) -> bool {
    let noted = publisher.publish(|stats| {
        stats.record_capture(width, height);
        heartbeat(&publisher.shared.hb_capture_frame_ms);
    });
    noted.is_some()
}

/// The second screen `display` is at `size`, as capture saw it when its
/// duplication started or after a resize: the size the app shows. A size
/// changed in Windows' display settings is left as it is and not saved;
/// the next settle uses the choice saved in the app.
#[cfg(any(windows, test))]
fn note_vdd_size(publisher: Publisher, display: &str, size: (u32, u32)) {
    let shared = publisher.shared;
    if shared.vdd_output.lock().as_deref() == Some(display) {
        let mut live = shared.vdd_live.lock();
        publisher.publish(|_| live.size = Some(size));
    }
}

/// Bring a freshly attached second screen to the mode asked for, when
/// Windows restored another one for this set of displays, or the size with a
/// slower refresh rate, and log the mode Windows runs it in, once per attach.
/// Only the virtual display changes: where Windows moved one of the PC's own
/// for it, that is put back, or the change undone: then the second value is
/// true. The third is true when Windows refused the refresh rate now.
#[cfg(windows)]
fn settle_vdd_mode(
    shared: &SharedControl,
    chosen: OutputInfo,
    requested: Option<crate::vdd_settings::VddMode>,
    mut heartbeat: impl FnMut(),
) -> (OutputInfo, bool, bool) {
    use crate::vdd_device::{offered_modes, running_hz};
    use crate::vdd_settings::{slower, VddMode};
    let size = |mode: VddMode| (mode.width, mode.height);
    let runs = |output: &OutputInfo, hz: Option<u32>| match hz {
        Some(hz) => format!("{}x{}@{hz}", output.width, output.height),
        None => format!("{}x{}", output.width, output.height),
    };
    let at = (chosen.width, chosen.height);
    let hz = running_hz(&chosen.device_name);
    let attached = runs(&chosen, hz);
    let refused = shared.vdd_live.lock().refused_rate;
    let Some(mode) = crate::vdd_settings::mode_to_set(requested, at, hz, refused) else {
        info!(
            mode = %attached,
            requested = %requested.map_or("the driver's modes".to_string(), |m| m.to_string()),
            "Second screen mode"
        );
        return (chosen, false, false);
    };
    let only_rate = size(mode) == at;
    let has_rate = |offer: &VddMode| size(*offer) == at && !slower(Some(offer.refresh_hz), mode);
    if only_rate && !offered_modes(&chosen.device_name).iter().any(has_rate) {
        info!(
            mode = %attached,
            requested = %mode,
            "Second screen mode: Windows doesn't offer this refresh rate"
        );
        return (chosen, false, true);
    }
    // A saved size the driver no longer offers gives way to the iPad's own.
    let modes = shared
        .vdd_prepared
        .lock()
        .as_ref()
        .map_or_else(Vec::new, |prepared| prepared.modes.clone());
    let tries = if only_rate {
        vec![mode]
    } else {
        crate::vdd_settings::modes_to_try(mode, &modes)
    };
    use crate::arrangement::Displays as _;
    let before = crate::arrangement::Windows.read();
    let screens = before.as_ref().map_or(&[][..], |(screens, _)| screens);
    let corner = |mode: VddMode| {
        let size = (mode.width as i32, mode.height as i32);
        crate::arrangement::corner_for(screens, size)
    };
    let mut set = false;
    let mut fallback = None;
    for &attempt in &tries {
        set = (size(attempt) == at && !only_rate)
            || crate::vdd_device::set_display_mode(&chosen.device_name, attempt, corner(attempt));
        if set {
            fallback = (attempt != mode).then_some(attempt);
            break;
        }
    }
    if !set && !only_rate {
        // The driver offers neither: take the sharpest that fits.
        let last = *tries.last().expect("the requested mode");
        let offered = crate::vdd_settings::sizes(&offered_modes(&chosen.device_name));
        if let Some((width, height)) =
            crate::vdd_settings::best_offered(last, &offered).filter(|&size| size != at)
        {
            let size = VddMode {
                width,
                height,
                ..last
            };
            set = crate::vdd_device::set_display_mode(&chosen.device_name, size, corner(size));
            fallback = Some(size);
        }
    }
    let target = fallback.unwrap_or(mode);
    // Windows applies the change asynchronously to DXGI's view of the output.
    let mut wait_for = |size: (u32, u32)| {
        let mut now = chosen.clone();
        for _ in 0..30 {
            heartbeat();
            if let Some(output) = listing::outputs(shared)
                .into_iter()
                .find(|output| output.device_name == chosen.device_name)
            {
                now = output;
            }
            if !set || (now.width, now.height) == size {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        now
    };
    let mut now = wait_for((target.width, target.height));
    let mut undone = false;
    if let Some(before) = before.as_ref().filter(|_| set) {
        match crate::arrangement::keep_own(&mut crate::arrangement::Windows, before) {
            Ok(false) => {}
            Ok(true) => info!("Put the PC's own screens back after the second screen's change"),
            Err(error) => {
                warn!(
                    ?error,
                    "The PC's own screens moved with the second screen's change — undoing it"
                );
                undone = true;
                now = wait_for(at);
            }
        }
    }
    // When no mode could be set, the sizes Windows offers for the display
    // now, so a log shows why.
    let offered = if set {
        String::new()
    } else {
        let offered = crate::vdd_settings::sizes(&offered_modes(&chosen.device_name));
        crate::vdd_settings::sizes_text(&offered)
    };
    let hz = running_hz(&now.device_name);
    let slow = (only_rate || (now.width, now.height) == size(mode)) && slower(hz, mode);
    info!(
        mode = %runs(&now, hz),
        requested = %mode,
        attached = %attached,
        fallback = %fallback.map_or("none".to_string(), |m| m.to_string()),
        set,
        offered = %offered,
        "Second screen mode"
    );
    (now, undone, slow)
}

/// Log how Windows sees the displays, before the Disable task removes the
/// virtual one. One record per failure; see `vdd_snapshot`. `request` is
/// what the worker asked of the driver before its Enable.
#[cfg(windows)]
fn log_failure_snapshot(device: crate::vdd::EnableReport, request: Option<&VddRequest>) {
    let (pin, before) = request.map_or((Err("no settings prepared"), &[][..]), |request| {
        (request.pin.clone(), &request.before[..])
    });
    let snapshot = crate::vdd_snapshot::collect(device, pin, before);
    warn!(
        "Virtual display failure snapshot {}",
        crate::vdd_snapshot::line(&snapshot)
    );
}

/// A start that a mode change ended after this long without a display is
/// worth a snapshot: on PCs where it works, the display attaches within
/// milliseconds of the Enable task.
#[cfg(any(windows, test, debug_assertions))]
const CANCELLED_SNAPSHOT_AFTER: Duration = Duration::from_secs(2);

/// Whether a cancelled attach that waited `waited` logs a snapshot: once per
/// launch (`logged`). In 0.3.2 the iPad's own 10 s limit ended every attempt
/// on PCs whose display never attached, so no failure snapshot was ever
/// written. The iPad no longer ends a start, which times out and logs its
/// own snapshot; the user choosing another mode while it waits still does.
#[cfg(any(windows, test, debug_assertions))]
fn snapshot_cancelled_attach(waited: Duration, logged: &std::sync::atomic::AtomicBool) -> bool {
    waited >= CANCELLED_SNAPSHOT_AFTER && !logged.swap(true, std::sync::atomic::Ordering::Relaxed)
}

/// Debug builds only, to check the failure path on a PC whose virtual
/// display works: `ETERNAL_SIMULATE_ATTACH_TIMEOUT=1` treats it as not
/// attached after the normal wait.
#[cfg(all(windows, debug_assertions))]
fn simulated_attach_timeout() -> bool {
    std::env::var_os("ETERNAL_SIMULATE_ATTACH_TIMEOUT").is_some()
}

#[cfg(all(windows, not(debug_assertions)))]
const fn simulated_attach_timeout() -> bool {
    false
}

/// Say why the second screen did not appear: on the home page each time,
/// and in the log once per iPad session for each state, so diagnostics show
/// it without repeating every retry.
#[cfg(windows)]
fn report_device(shared: &SharedControl, device: DeviceState) {
    static LOGGED: Mutex<Vec<(Option<u32>, DeviceState)>> = Mutex::new(Vec::new());
    let problem = device.problem();
    *shared.vdd_problem.lock() = Some(problem);
    let key = (shared.session.lock().session_id(), device);
    let mut logged = LOGGED.lock();
    logged.retain(|(session, _)| *session == key.0);
    if !logged.contains(&key) {
        logged.push(key);
        warn!(vdd_device = %device, ?problem, "Virtual display device state");
    }
}

#[cfg(windows)]
fn vdd_attach_timeout() -> Duration {
    std::env::var("ETERNAL_VDD_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&secs| secs > 0)
        .map(Duration::from_secs)
        .or_else(|| crate::remote_config::current().attach_timeout())
        .unwrap_or(Duration::from_secs(VDD_ATTACH_TIMEOUT_DEFAULT_SECS))
}

/// Windows won't duplicate `screen` from the card this process runs on (a
/// hybrid PC running EternalMonitor on its other card). Works out which card
/// the screen is wired to, from `facts` as just read (`None` when Windows
/// couldn't say), for the home page notice: again on every refusal until
/// Windows could say, and again after the cards or the screens' wiring
/// change, but logged only when the answer is new. `mirror_card`: the
/// screen is the one Mirror captures, from the card with this LUID.
///
/// The mirror counts as refused ([`second_screen::note_mirror_refused`])
/// only when `facts` wire the screen to another card than `mirror_card`.
/// Without that evidence (no facts, or the screen on the capture card)
/// DXGI_ERROR_UNSUPPORTED may be a passing desktop mode change, and the
/// second screen's failures are remembered as on any PC.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn note_gpu_refused(
    shared: &SharedControl,
    screen: &str,
    facts: Option<crate::gpu_preference::GpuFacts>,
    mirror_card: Option<crate::gpu_preference::AdapterId>,
) {
    if let Some(card) = mirror_card {
        if facts
            .as_ref()
            .is_some_and(|facts| facts.wired_elsewhere(screen, card))
        {
            let screen = screen.to_string();
            let refusal = second_screen::MirrorRefusal { screen, card };
            second_screen::note_mirror_refused(shared, Some(refusal));
        }
    }
    let (checked, moved) = shared.screen_watch.lock().refused(screen, facts.clone());
    let facts = facts.unwrap_or_default();
    let app_gpu = facts.running_on().map_or("unknown", |a| a.name.as_str());
    if let Some(moved) = moved {
        info!(
            from_gpu = %moved.from.name,
            to_gpu = %moved.to.name,
            app_gpu,
            "The screen EternalMonitor mirrors moved to another graphics card"
        );
    }
    let Some(diagnosis) = checked else {
        return;
    };
    let card = |preference| {
        facts
            .card_for(preference)
            .map_or("unknown", |a| a.name.as_str())
    };
    info!(
        screen_gpu = diagnosis.as_ref().map_or("unknown", |d| d.screen_gpu.as_str()),
        app_gpu,
        switch = ?diagnosis.as_ref().and_then(|d| d.preference),
        cards = facts.adapters.len(),
        power_saving_gpu = card(crate::gpu_preference::Preference::PowerSaving),
        high_performance_gpu = card(crate::gpu_preference::Preference::HighPerformance),
        "Graphics card check: Windows won't share this screen from the card EternalMonitor runs on"
    );
    *shared.gpu_diagnosis.lock() = diagnosis;
}

/// Windows duplicates the screen Mirror captures from `app`, the card this
/// process captures on (`None` when DXGI didn't describe it). An earlier
/// refusal's diagnosis no longer holds, whichever card it named: drop it,
/// so the next refusal names the card the screen is on then. A move back
/// from another card, told apart by LUID, is logged once.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn note_mirror_works(
    shared: &SharedControl,
    app: Option<&crate::gpu_preference::Adapter>,
) {
    second_screen::note_mirror_refused(shared, None);
    *shared.gpu_diagnosis.lock() = None;
    let Some(moved) = shared.screen_watch.lock().works(app) else {
        return;
    };
    info!(
        from_gpu = %moved.from.name,
        to_gpu = %moved.to.name,
        "The screen EternalMonitor mirrors moved back to the graphics card EternalMonitor runs on"
    );
}

/// Is an iPad currently registered as a receiver? The virtual display is brought up only while
/// a client is connected, so an idle PC never shows a phantom second monitor.
#[cfg(windows)]
pub(crate) fn client_connected(shared: &SharedControl) -> bool {
    shared.client_connected()
}

/// Reconcile the virtual display device to the requested target and return the concrete
/// target to capture. `VirtualExtended` captures the virtual display once it is attached and
/// a viewer is connected (or one left less than [`second_screen::RELEASE_GRACE`] ago), and
/// mirrors `PrimaryAuto` otherwise: while [`second_screen`] turns the display on beside the
/// mirror, after it failed to, and with nobody connected. Any other target turns the display
/// off. Never waits for the driver: the [`second_screen`] worker changes it, and the mirror
/// must not wait behind a slow Enable or attach.
#[cfg(any(windows, test, debug_assertions))]
pub(crate) fn reconcile_virtual_display(
    target: &CaptureTarget,
    publisher: Publisher,
) -> Option<CaptureTarget> {
    let shared = publisher.shared;
    if !capture_is_current(shared, publisher.generation) {
        return None;
    }
    match target {
        CaptureTarget::VirtualExtended => {
            // A restart must not erase a second screen that already failed
            // to show an image: it goes back to the mirror now.
            if let Some(reason) = second_screen::take_unproven(shared, Instant::now()) {
                warn!(
                    second_screen_fallback = reason,
                    prove_timeout_ms = second_screen::PROVE_TIMEOUT.as_millis() as u64,
                    "The virtual display showed no picture — mirroring the primary display instead"
                );
                second_screen::send(shared, second_screen::Command::Fallback(reason));
                return Some(CaptureTarget::PrimaryAuto);
            }
            let connected = shared.client_connected();
            let status = *shared.vdd_status.lock();
            if matches!(
                status,
                VddStatus::Attaching | VddStatus::Failed | VddStatus::TaskFailed
            ) {
                return Some(CaptureTarget::PrimaryAuto);
            }
            // Settings and codec changes restart capture without removing the
            // managed monitor, and the stream moves onto it this way once it
            // attaches. Reuse that output rather than turning it on again.
            let attached = second_screen::reusable_output(shared).and_then(|name| {
                listing::outputs_for(publisher)
                    .into_iter()
                    .find(|output| !output.is_primary && output.device_name == name)
            });
            // Gone from the desktop, the listing cleared its proof.
            if let Some(output) = attached {
                if status == VddStatus::Active
                    && (connected || shared.second_screen.lock().keep_without_viewer())
                {
                    let proof_output = (output.adapter_id, output.device_name.clone());
                    // Listing the outputs can outlast this pipeline.
                    second_screen::start_proving_kept(publisher, proof_output)?;
                    return Some(CaptureTarget::Output(output.device_name));
                }
            }
            // The transport's next tick starts the display beside this mirror.
            // A viewer that arrived meanwhile may already have claimed it.
            {
                let mut status = shared.vdd_status.lock();
                publisher.publish(|_| {
                    if *status != VddStatus::Attaching {
                        *status = VddStatus::WaitingForClient;
                    }
                })?;
            }
            if !connected {
                info!(
                    "Extended display selected but no iPad has connected yet — leaving the \
                     virtual display off and mirroring the primary display until a client registers"
                );
                if second_screen::needs_release(shared) {
                    second_screen::send(shared, second_screen::Command::Release);
                }
            }
            Some(CaptureTarget::PrimaryAuto)
        }
        other => {
            // Any non-virtual target: ensure the virtual display is off.
            {
                let mut status = shared.vdd_status.lock();
                publisher.publish(|_| *status = VddStatus::Inactive)?;
            }
            second_screen::request_release(shared);
            Some(other.clone())
        }
    }
}

/// What a static display's capture has to show. Sending the cached picture
/// again keeps the viewer's stream alive while the desktop changes nothing.
#[cfg(any(windows, test))]
#[derive(Debug, Default)]
pub(crate) struct Picture {
    /// The current duplication has delivered an image: the first frames of a
    /// new one carry none (see [`frame_has_image`]).
    pub seen_image: bool,
    /// The cached picture is a real image, not the black start frame.
    real: bool,
    /// When a duplication was re-created with a real picture cached and no
    /// new image since.
    held_since: Option<Instant>,
}

/// How long a second screen resends its cached picture after its
/// duplication was re-created without a new image. A virtual display that
/// stopped sending frames looks the same as one that shows nothing new, and
/// the resends hid it from the watchdog; after this the stage opens it
/// again without the cached picture, and the watchdog judges what follows.
#[cfg(any(windows, test))]
pub(crate) const PICTURE_HOLD: Duration = Duration::from_secs(15);

#[cfg(any(windows, test))]
impl Picture {
    /// An image was read back into the cache.
    pub fn cached(&mut self) {
        self.real = true;
        self.held_since = None;
    }

    /// The lost duplication was re-created. The cached picture is still the
    /// screen's: a static second screen shows nothing new after a lock screen
    /// or a UAC prompt, and while keepalives waited for a new image the
    /// watchdog restarted the pipeline under the viewer ("no captured frame
    /// for 5039ms with a client connected"). It is resent for at most
    /// [`PICTURE_HOLD`] from the first re-creation without a new image.
    pub fn recreated(&mut self, now: Instant) {
        self.seen_image = false;
        if self.real {
            self.held_since.get_or_insert(now);
        }
    }

    /// The resolution changed: the cache is a black frame of the new size.
    pub fn resized(&mut self) {
        self.real = false;
        self.held_since = None;
    }

    /// A second screen has resent its cached picture for [`PICTURE_HOLD`]
    /// without a new image: the stage opens it again.
    pub fn held_too_long(&self, now: Instant, second_screen: bool) -> bool {
        second_screen
            && self
                .held_since
                .is_some_and(|since| now.duration_since(since) >= PICTURE_HOLD)
    }

    pub fn real(&self) -> bool {
        self.real
    }
}

/// Naps up to `total` in slices of at most 50 ms, calling `heartbeat` before
/// each, and stops as soon as `wake` says to: a viewer that connected during
/// the idle throttle's 250 ms nap waited out the rest of it before capture
/// resent the picture.
#[cfg(any(windows, test))]
pub(crate) fn nap_unless(
    total: Duration,
    mut wake: impl FnMut() -> bool,
    mut heartbeat: impl FnMut(),
    mut sleep: impl FnMut(Duration),
) {
    const SLICE: Duration = Duration::from_millis(50);
    let mut left = total;
    while !left.is_zero() && !wake() {
        heartbeat();
        let nap = left.min(SLICE);
        sleep(nap);
        left -= nap;
    }
}

/// How long a mirror's new duplication may go without an image before its
/// start picture is read through GDI instead (see [`StartPicture`]).
#[cfg(any(windows, test))]
pub(crate) const START_PICTURE_GRACE: Duration = Duration::from_millis(100);

/// A mirror's start picture when its duplication gives none. Desktop
/// Duplication delivers an image only once the desktop presents one. A
/// display that went to sleep, and possibly a desktop that changes nothing,
/// presents none: the encoder then opened only at the 750 ms keepalive, which sent the
/// black start frame, and the viewer saw black until the desktop changed.
/// GDI still reads what the desktop shows.
#[cfg(any(windows, test))]
#[derive(Debug)]
pub(crate) struct StartPicture {
    since: Instant,
    tried: bool,
}

#[cfg(any(windows, test))]
impl StartPicture {
    pub fn new(now: Instant) -> Self {
        Self {
            since: now,
            tried: false,
        }
    }

    /// A duplication was created again, or its picture size changed.
    pub fn duplicated(&mut self, now: Instant) {
        *self = Self::new(now);
    }

    /// Whether to read the start picture through GDI now: once per
    /// duplication, [`START_PICTURE_GRACE`] after it was created, while the
    /// cache holds no real picture (`real`, see [`Picture::real`]). Never on
    /// the second screen, whose image from the duplication is its proof.
    pub fn due(&mut self, real: bool, second_screen: bool, now: Instant) -> bool {
        if real || second_screen || self.tried {
            return false;
        }
        if now.saturating_duration_since(self.since) < START_PICTURE_GRACE {
            return false;
        }
        self.tried = true;
        true
    }
}

/// Whether an idle keepalive may resend the last frame. Before the second
/// screen has delivered an image, that frame is the black placeholder:
/// sending it would replace the iPad's mirror with black, so the switch
/// waits for a real picture, or falls back to the mirror.
#[cfg(any(windows, test))]
pub(crate) fn keepalive_allowed(seen_image: bool, second_screen: bool) -> bool {
    seen_image || !second_screen
}

/// How long a keyframe request waits for the encoder to take the resent frame
/// before the picture is resent again.
const KEYFRAME_RESEND: Duration = Duration::from_millis(100);

/// Whether an idle display's last picture is due to be resent to the viewer.
/// A keyframe request (a viewer that joined or lost its picture) is answered
/// at once when there is a real picture to send: a viewer back within the
/// second screen's grace period otherwise waited for the next keepalive, up
/// to 750 ms, before the encoder could start its session.
pub(crate) fn keepalive_due(
    since_send: Duration,
    keyframe_requested: bool,
    seen_image: bool,
) -> bool {
    since_send >= IDLE_KEEPALIVE
        || (keyframe_requested && seen_image && since_send >= KEYFRAME_RESEND)
}

/// Reads back an acquired frame for the encoder. Only an image that was read
/// back counts as the second screen's proof: when the readback fails, the
/// proof stays pending for the capture error that follows.
#[cfg(any(windows, test))]
pub(crate) fn read_back_image<T, E>(
    shared: &SharedControl,
    generation: u64,
    seen_image: &mut bool,
    read: impl FnOnce() -> Result<Option<T>, E>,
) -> Result<Option<T>, E> {
    let image = read()?;
    if image.is_some() && !std::mem::replace(seen_image, true) {
        second_screen::note_image(shared, generation);
    }
    Ok(image)
}

/// Runs the platform capture loop on the CURRENT thread until stop/close,
/// publishing frames into `slot`. The supervisor spawns and monitors this.
pub fn run_capture_stage(
    slot: FrameSlot,
    shared: SharedControl,
    generation: u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    struct CloseOnExit(FrameSlot);
    impl Drop for CloseOnExit {
        fn drop(&mut self) {
            self.0.close();
        }
    }
    let guard = CloseOnExit(slot.handle());
    let result = recovery::run_until_unblocked(
        Publisher::new(&shared, generation),
        |frame_number| {
            hold_for_tablet(&shared, generation);
            let result = run_platform_loop(&guard.0, shared.clone(), generation, frame_number);
            if let Err(error) = &result {
                note_stage_error(&shared, generation, error.as_ref());
            }
            result
        },
        |delay| {
            wait_while_blocked(&shared, generation, delay, || {
                #[cfg(target_os = "macos")]
                if shared.this_mac {
                    return mac_screen::away().is_none();
                }
                listing::any_attached(&shared)
            })
        },
    );
    stage_exit(result, stopping(&shared, generation))
}

/// A graphics tablet shares no picture. Once it is chosen, open no display
/// again while the restart that ends this stream is on its way.
fn hold_for_tablet(shared: &SharedControl, generation: u64) {
    while shared
        .tablet_requested
        .load(std::sync::atomic::Ordering::SeqCst)
        && !stopping(shared, generation)
    {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The stream is stopping, or a newer generation has replaced this one.
fn stopping(shared: &SharedControl, generation: u64) -> bool {
    !shared.running.load(std::sync::atomic::Ordering::SeqCst)
        || !crate::supervisor::generation_is_current(generation)
}

/// How the capture stage ends. An error once the stream is stopping is the
/// stop: tearing the display down can fail the call in flight ("The
/// parameter is incorrect"), and that is no capture failure for the
/// supervisor to restart or count.
fn stage_exit(
    result: Result<(), Box<dyn std::error::Error + Send + Sync>>,
    stopping: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    match result {
        Err(e) if stopping => {
            info!(error = %e, "Capture loop stopped with the stream");
            Ok(())
        }
        Err(e) => {
            error!(error = %e, "Capture loop exited with error");
            Err(e)
        }
        Ok(()) => Ok(()),
    }
}

/// What a capture attempt's error says about a second screen proving
/// itself. A [`recovery::Reopen`] is not a capture error: the stage opens
/// the display again at once, and the proof keeps its deadline. Noting it
/// as one failed the proof, and a display that moved during the first
/// proof went back to the mirror.
fn note_stage_error(
    shared: &SharedControl,
    generation: u64,
    error: &(dyn std::error::Error + Send + Sync + 'static),
) {
    if recovery::passing_error(error) {
        second_screen::note_interruption(shared, generation);
    } else {
        second_screen::note_persistent_error(shared, generation);
    }
    if error.downcast_ref::<recovery::Reopen>().is_none() {
        second_screen::note_capture_error(shared, generation);
    }
}

/// While no display is on, how often the wait looks for one to come back.
const DISPLAY_LOOK: Duration = Duration::from_millis(250);

/// Sleeps between blocked-capture retries. The watchdog has nothing to fix
/// while Windows withholds the desktop, so the stage keeps its heartbeats.
/// While no display is on, `display_back` is asked every [`DISPLAY_LOOK`]
/// and a display that came back ends the wait: the retries settle 5 s
/// apart, and the picture came back up to 5 s after the screen did.
fn wait_while_blocked(
    shared: &SharedControl,
    generation: u64,
    delay: Duration,
    display_back: impl FnMut() -> bool,
) -> bool {
    wait_while_blocked_on(
        shared,
        generation,
        delay,
        display_back,
        Instant::now,
        std::thread::sleep,
    )
}

/// [`wait_while_blocked`] on the clock `now`, sleeping with `sleep`.
fn wait_while_blocked_on(
    shared: &SharedControl,
    generation: u64,
    delay: Duration,
    mut display_back: impl FnMut() -> bool,
    mut now: impl FnMut() -> Instant,
    mut sleep: impl FnMut(Duration),
) -> bool {
    use std::sync::atomic::Ordering;
    let start = now();
    let deadline = start + delay;
    let mut next_look = start + DISPLAY_LOOK;
    loop {
        if !shared.running.load(Ordering::SeqCst)
            || !crate::supervisor::generation_is_current(generation)
        {
            return false;
        }
        hold_heartbeats(shared);
        let at = now();
        if at >= deadline {
            return true;
        }
        if at >= next_look {
            next_look = at + DISPLAY_LOOK;
            let block = *shared.capture_block.lock();
            let ends = match block {
                Some(recovery::CaptureBlock::NoDisplay) => true,
                // Only macOS says when its screen is unlocked.
                Some(recovery::CaptureBlock::SecureDesktop) => cfg!(target_os = "macos"),
                _ => false,
            };
            if ends && display_back() {
                return true;
            }
        }
        sleep((deadline - at).min(Duration::from_millis(50)));
    }
}

fn hold_heartbeats(shared: &SharedControl) {
    use std::sync::atomic::Ordering;
    let now_ms = crate::clock::host_now_us() / 1000;
    shared.hb_capture_loop_ms.store(now_ms, Ordering::Relaxed);
    shared.hb_capture_frame_ms.store(now_ms, Ordering::Relaxed);
    shared.hb_encode_frame_ms.store(now_ms, Ordering::Relaxed);
}

/// `progress` for a time-limited call capture makes before its loop runs:
/// the call's own limit, not the watchdog, decides when it took too long.
/// A generation that was replaced meanwhile stamps nothing.
#[cfg_attr(not(windows), allow(dead_code))] // Only DXGI capture waits on one.
pub(crate) fn hold_watchdog(shared: &SharedControl, generation: u64) -> impl FnMut() + '_ {
    move || {
        if crate::supervisor::generation_is_current(generation) {
            hold_heartbeats(shared);
        }
    }
}

/// A producer/consumer pair for the capture→encoder handoff.
pub fn frame_slot() -> (FrameSlot, FrameSlot) {
    let producer = FrameSlot::new();
    let consumer = producer.handle();
    (producer, consumer)
}

/// `ETERNAL_CAPTURE=synthetic`: the test pattern instead of the desktop, and
/// no virtual display. On a Mac it also keeps the input recorder.
#[cfg(any(windows, target_os = "macos"))]
pub fn synthetic_requested() -> bool {
    std::env::var("ETERNAL_CAPTURE").is_ok_and(|v| v.trim().eq_ignore_ascii_case("synthetic"))
}

/// Whether this program shares the Mac it runs on. With the test pattern it
/// stands in for a PC, also on a Mac.
pub fn shares_this_mac() -> bool {
    #[cfg(target_os = "macos")]
    return !synthetic_requested();
    #[cfg(not(target_os = "macos"))]
    false
}

#[cfg(windows)]
fn run_platform_loop(
    slot: &FrameSlot,
    shared: SharedControl,
    generation: u64,
    frame_number: &mut u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if synthetic_requested() {
        synthetic::run_capture_loop(slot, shared, generation, frame_number)
    } else {
        dxgi::run_capture_loop(slot, shared, generation, frame_number)
    }
}

#[cfg(target_os = "macos")]
fn run_platform_loop(
    slot: &FrameSlot,
    shared: SharedControl,
    generation: u64,
    frame_number: &mut u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if shared.this_mac {
        mac_screen::run_capture_loop(slot, shared, generation, frame_number)
    } else {
        synthetic::run_capture_loop(slot, shared, generation, frame_number)
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn run_platform_loop(
    slot: &FrameSlot,
    shared: SharedControl,
    generation: u64,
    frame_number: &mut u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    synthetic::run_capture_loop(slot, shared, generation, frame_number)
}

/// Choose the freshly-attached virtual output: the first non-primary output whose device name was
/// not present in `before` (the snapshot taken just before enabling the VDD). Returns `None` when
/// no new output has appeared yet, so the caller keeps polling instead of grabbing a pre-existing
/// real second monitor.
#[cfg(any(windows, test, debug_assertions))]
fn pick_new_virtual_output<'a>(before: &[String], now: &'a [OutputInfo]) -> Option<&'a OutputInfo> {
    now.iter()
        .filter(|o| !o.is_primary)
        .find(|o| !before.contains(&o.device_name))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use parking_lot::Mutex;

    use crate::control::{CaptureTarget, SharedControl};
    use crate::stats::PipelineStats;
    use crate::supervisor::Publisher;

    /// [`super::reconcile_virtual_display`] as the running pipeline
    /// `generation` calls it.
    pub(crate) fn reconcile_virtual_display(
        target: &CaptureTarget,
        shared: &SharedControl,
        generation: u64,
    ) -> Option<CaptureTarget> {
        let mut stats = PipelineStats::default();
        stats.mark_pipeline_started();
        let publisher = Publisher {
            shared,
            generation,
            stats: &Mutex::new(stats),
        };
        super::reconcile_virtual_display(target, publisher)
    }

    /// Log lines `run` writes on this thread.
    fn logged(run: impl FnOnce()) -> String {
        #[derive(Clone)]
        struct Captured(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Captured {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let writer = Captured(buffer.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        crate::logging::prepare_log_capture();
        tracing::subscriber::with_default(subscriber, run);
        let text = String::from_utf8_lossy(&buffer.lock()).into_owned();
        text
    }

    fn failed() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Err("The parameter is incorrect. (0x80070057)".into())
    }

    /// A call that fails as the stream stops is the stop: logged at info,
    /// and the stage ends as completed, so the supervisor neither restarts
    /// nor counts it.
    #[test]
    fn an_error_as_the_stream_stops_is_a_stop() {
        let mut result = None;
        let text = logged(|| result = Some(super::stage_exit(failed(), true)));
        assert!(result.unwrap().is_ok());
        assert!(text.contains(" INFO ") && !text.contains("ERROR"), "{text}");
        assert!(
            text.contains("Capture loop stopped with the stream"),
            "{text}"
        );
    }

    /// While the stream runs, the same error is a capture failure, as before.
    #[test]
    fn an_error_while_streaming_is_still_a_failure() {
        let mut result = None;
        let text = logged(|| result = Some(super::stage_exit(failed(), false)));
        assert!(result.unwrap().is_err());
        assert!(
            text.contains("ERROR") && text.contains("Capture loop exited with error"),
            "{text}"
        );
        let text = logged(|| assert!(super::stage_exit(Ok(()), true).is_ok()));
        assert_eq!(text, "");
    }

    /// Stopping is `running` off, or a newer generation.
    #[test]
    fn a_stage_is_stopping_once_its_stream_stops_or_is_replaced() {
        use std::sync::atomic::Ordering;
        let shared = SharedControl::new(0, 1);
        let live = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        shared.running.store(false, Ordering::SeqCst);
        assert!(super::stopping(&shared, live));
        shared.running.store(true, Ordering::SeqCst);
        assert!(super::stopping(&shared, live.wrapping_add(1_000_000)));
    }

    #[test]
    fn a_timed_take_returns_a_frame_nothing_or_the_close() {
        let (producer, consumer) = super::frame_slot();
        let frame = |frame_number| super::RawFrame {
            frame_number,
            timestamp: Instant::now(),
            data: Arc::new(Vec::new()),
            width: 2,
            height: 2,
            cached: false,
            #[cfg(target_os = "macos")]
            surface: None,
        };
        let short = Duration::from_millis(5);
        assert!(matches!(
            consumer.take_within(short, &mut None),
            super::Taken::Nothing
        ));
        producer.publish(frame(1));
        assert!(matches!(
            consumer.take_within(short, &mut None),
            super::Taken::Frame(taken) if taken.frame_number == 1
        ));
        let waiting =
            std::thread::spawn(move || consumer.take_within(Duration::from_secs(10), &mut None));
        std::thread::sleep(Duration::from_millis(20));
        producer.publish(frame(2));
        assert!(matches!(
            waiting.join().unwrap(),
            super::Taken::Frame(taken) if taken.frame_number == 2
        ));
        let (producer, consumer) = super::frame_slot();
        producer.close();
        assert!(matches!(
            consumer.take_within(short, &mut None),
            super::Taken::Closed
        ));
    }

    /// The synthetic source recycles three buffers. A taker that still held
    /// a kept picture next to the frame it took, while capture published a
    /// third, left capture no buffer to render its next frame into.
    #[test]
    fn a_frame_taken_in_place_of_a_kept_one_leaves_capture_a_free_buffer() {
        let (producer, consumer) = super::frame_slot();
        let pool: Vec<Arc<Vec<u8>>> = (0..3).map(|_| Arc::new(vec![0u8; 16])).collect();
        let frame = |n: usize| super::RawFrame {
            frame_number: n as u64,
            timestamp: Instant::now(),
            data: Arc::clone(&pool[n]),
            width: 2,
            height: 2,
            cached: false,
            #[cfg(target_os = "macos")]
            surface: None,
        };
        let mut kept = Some(frame(0));
        producer.publish(frame(1));
        let third = frame(2);
        let capture = producer.handle();
        // The taker is descheduled right after the take: capture publishes
        // its third buffer and looks for a free one, as the synthetic source
        // does before it renders.
        consumer.after_take(move || {
            capture.publish(third.clone());
            assert!(
                pool.iter().any(|buffer| Arc::strong_count(buffer) == 1),
                "capture has no free buffer for its next frame"
            );
        });
        let taken = consumer.take_within(Duration::from_secs(1), &mut kept);
        assert!(matches!(taken, super::Taken::Frame(frame) if frame.frame_number == 1));
        assert!(kept.is_none());
    }

    #[test]
    fn the_idle_nap_ends_when_a_viewer_connects() {
        let slept = std::cell::RefCell::new(Vec::new());
        let checks = std::cell::Cell::new(0);
        super::nap_unless(
            Duration::from_millis(250),
            || {
                checks.set(checks.get() + 1);
                checks.get() > 2
            },
            || {},
            |nap| slept.borrow_mut().push(nap),
        );
        let total: Duration = slept.borrow().iter().sum();
        assert!(
            total <= Duration::from_millis(100),
            "napped {total:?} after the viewer connected"
        );
        assert!(slept
            .borrow()
            .iter()
            .all(|nap| *nap <= Duration::from_millis(50)));
        // Nobody connects: the whole nap.
        let slept = std::cell::RefCell::new(Vec::new());
        super::nap_unless(
            Duration::from_millis(250),
            || false,
            || {},
            |nap| slept.borrow_mut().push(nap),
        );
        assert_eq!(
            slept.borrow().iter().sum::<Duration>(),
            Duration::from_millis(250)
        );
    }

    #[test]
    fn a_mirror_without_an_image_reads_its_start_picture_once_after_the_grace() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut gdi = super::StartPicture::new(start);
        assert!(
            !gdi.due(false, false, at(50)),
            "the duplication may still give one"
        );
        assert!(gdi.due(false, false, at(100)));
        assert!(!gdi.due(false, false, at(200)), "once per duplication");
        // A new duplication (after access was lost, or a size change) whose
        // cache is black tries again.
        gdi.duplicated(at(1000));
        assert!(!gdi.due(false, false, at(1050)));
        assert!(gdi.due(false, false, at(1100)));
    }

    #[test]
    fn a_real_picture_or_a_second_screen_never_reads_the_start_picture() {
        let start = Instant::now();
        let later = start + Duration::from_secs(5);
        let mut gdi = super::StartPicture::new(start);
        assert!(
            !gdi.due(true, false, later),
            "the duplication gave an image"
        );
        assert!(
            !gdi.due(false, true, later),
            "a second screen proves itself"
        );
        // Neither used up the one try.
        assert!(gdi.due(false, false, later));
    }

    #[test]
    fn pointer_only_frames_are_not_read_back_before_the_first_image() {
        assert!(!frame_has_image(0, false), "blank first frame");
        assert!(frame_has_image(756_304_210_358, false));
        // Once an image exists the surface holds it; pointer moves still render.
        assert!(frame_has_image(0, true));
    }

    /// While only the pointer moves and the iPad draws it, the duplication
    /// returns pointer updates (here 600 a second) and never times out. The
    /// last picture must still go out every keepalive, and a keyframe request
    /// be answered within its resend time, as on a still desktop.
    #[test]
    fn pointer_only_updates_keep_the_picture_alive_for_an_ipad_that_draws_it() {
        assert_eq!(acquired(0, false, true), Acquired::Skip, "no image yet");
        assert_eq!(acquired(0, true, false), Acquired::ReadBack, "older iPad");
        assert_eq!(
            acquired(42, true, true),
            Acquired::ReadBack,
            "the desktop changed"
        );
        let mut since_send = Duration::ZERO;
        let mut resends = Vec::new();
        let step = Duration::from_micros(1_600);
        let mut now = Duration::ZERO;
        let (mut asked, mut pending) = (false, false);
        while now < Duration::from_secs(3) {
            now += step;
            since_send += step;
            if !asked && now >= Duration::from_millis(2_000) {
                (asked, pending) = (true, true);
            }
            assert_eq!(acquired(0, true, true), Acquired::PointerOnly);
            if keepalive_due(since_send, pending, true) {
                resends.push(now);
                since_send = Duration::ZERO;
                pending = false;
            }
        }
        assert!(resends.len() >= 4, "{resends:?}");
        for pair in resends.windows(2) {
            assert!(pair[1] - pair[0] <= IDLE_KEEPALIVE + step, "{resends:?}");
        }
        assert!(
            resends.iter().any(|at| *at >= Duration::from_millis(2_000)
                && *at <= Duration::from_millis(2_000) + KEYFRAME_RESEND + step),
            "the keyframe request waited: {resends:?}"
        );
    }

    /// #183 is a second screen report: with the driver's hardware cursor
    /// the second screen sends the pointer apart, as Mirror does. Review
    /// r4: an image goes into the picture when it is larger than the caps
    /// the running driver started with, the user's own (64, 256) as well as
    /// this host's 128.
    #[test]
    fn the_second_screen_places_the_pointer_by_the_running_drivers_caps() {
        use crate::vdd_settings::{CursorCaps, DriverCursor};
        use PointerPlace::{Apart, InPicture, Unknown};
        let caps = |max| {
            DriverCursor::Hardware(CursorCaps {
                max_x: max,
                max_y: max,
                alpha: true,
                xor: 2,
            })
        };
        for (second_screen, driver, shape, place) in [
            (false, DriverCursor::Software, Some((300, 300)), Apart),
            (false, DriverCursor::Unknown, Some((32, 32)), Apart),
            (true, caps(128), Some((32, 32)), Apart),
            (true, caps(128), None, Apart),
            (true, caps(128), Some((128, 128)), Apart),
            (true, caps(128), Some((129, 32)), InPicture),
            (true, caps(128), Some((32, 129)), InPicture),
            (true, caps(64), Some((64, 64)), Apart),
            (true, caps(64), Some((65, 64)), InPicture),
            (true, caps(64), Some((96, 96)), InPicture),
            (true, caps(256), Some((160, 160)), Apart),
            (true, caps(256), Some((256, 256)), Apart),
            (true, caps(256), Some((257, 32)), InPicture),
            (true, DriverCursor::Software, Some((32, 32)), InPicture),
            (true, DriverCursor::Software, None, InPicture),
            (true, DriverCursor::Unknown, Some((32, 32)), Unknown),
        ] {
            assert_eq!(
                pointer_place(second_screen, driver, shape),
                place,
                "second_screen={second_screen} driver={driver:?} shape={shape:?}"
            );
            assert_eq!(pointer_apart(true, place), place == Apart);
            assert!(!pointer_apart(false, place), "an older iPad");
        }
    }

    /// Review r7: an ACCESS_LOST from the rebuild's copy goes to the loop's
    /// handler, which keeps the cached picture, instead of ending the
    /// capture loop; a pending loss is handled before the rebuild is tried
    /// again; any other error still ends the loop.
    #[test]
    fn a_lost_duplication_during_the_pointer_rebuild_goes_to_the_handler() {
        const ACCESS_LOST: u32 = 0x887A_0026;
        const DEVICE_REMOVED: u32 = 0x887A_0005;
        let lost = |code: &u32| *code == ACCESS_LOST;
        assert_eq!(redraw_cached(false, || Ok(()), lost), Ok(Redraw::Copied));
        assert_eq!(
            redraw_cached(false, || Err(ACCESS_LOST), lost),
            Ok(Redraw::Lost(ACCESS_LOST))
        );
        assert_eq!(
            redraw_cached(false, || Err(DEVICE_REMOVED), lost),
            Err(DEVICE_REMOVED),
            "the device itself goes: the pipeline re-creates it"
        );
        let mut copied = false;
        assert_eq!(
            redraw_cached(
                true,
                || {
                    copied = true;
                    Ok::<(), u32>(())
                },
                lost
            ),
            Ok(Redraw::Later)
        );
        assert!(!copied, "not tried while a loss waits for the handler");
    }

    /// One pointer, never none and never two. Review r3: with the pointer
    /// in the picture Desktop Duplication can still report it visible,
    /// with a shape, at a stale spot, and drawing that over Windows' own
    /// left a second, frozen one. Review r4: where the driver can't be
    /// told, capture draws what Desktop Duplication reports, as 0.3.4 did,
    /// whoever the client is.
    #[test]
    fn capture_draws_the_pointer_only_when_nobody_else_does() {
        use PointerPlace::{Apart, InPicture, Unknown};
        assert!(
            composite_pointer(false, Apart, true, true),
            "Mirror, an older iPad"
        );
        assert!(
            !composite_pointer(true, Apart, true, true),
            "the iPad draws it"
        );
        for client_draws in [false, true] {
            assert!(
                !composite_pointer(client_draws, InPicture, true, true),
                "Windows drew it into the picture"
            );
            assert!(
                composite_pointer(client_draws, Unknown, true, true),
                "a driver that can't be told: as 0.3.4"
            );
            for place in [Apart, InPicture, Unknown] {
                assert!(
                    !composite_pointer(client_draws, place, false, true),
                    "hidden"
                );
                assert!(
                    !composite_pointer(client_draws, place, true, false),
                    "no shape yet"
                );
            }
        }
    }

    pub(super) fn connect_viewer(shared: &SharedControl) {
        connect_ipad(shared, 0, (2420, 1668));
    }

    /// An iPad with the id `device_id` and the panel `(w, h)` connects.
    pub(crate) fn connect_ipad(shared: &SharedControl, device_id: u64, panel: (u16, u16)) {
        connect_ipad_at(shared, device_id, panel, 60);
    }

    /// [`connect_ipad`] with the panel's refresh rate.
    pub(super) fn connect_ipad_at(
        shared: &SharedControl,
        device_id: u64,
        (w, h): (u16, u16),
        refresh_hz: u8,
    ) {
        use crate::transport::link::PeerId;
        use crate::transport::session::ConfigSource;
        use eternal_wire::v2::control::{ControlMessage, Hello2, StreamConfig, CAP_DECODE_H264};
        struct Config;
        impl ConfigSource for Config {
            fn stream_config(&self) -> StreamConfig {
                StreamConfig {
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
        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 1,
            listen_port: 50000,
            decoder_caps: CAP_DECODE_H264,
            feature_caps: 0,
            screen_px_w: w,
            screen_px_h: h,
            screen_pt_w: w / 2,
            screen_pt_h: h / 2,
            refresh_hz,
            device_name: "viewer".into(),
            device_id,
            preferred_fps: 0,
            auth_token: [0; 16],
            pairing_code: 0,
        });
        let peer = PeerId::udp(std::net::SocketAddr::from(([10, 0, 0, 2], 50000)));
        shared
            .session
            .lock()
            .handle_control(peer, 0, hello, &Config, Instant::now());
        assert!(shared.client_connected());
    }

    /// What `prepare_vdd_settings` writes for the connected iPad.
    pub(super) fn prepare_for_connected(shared: &SharedControl) {
        let (device, modes) = super::connected_vdd_modes(shared).expect("an iPad");
        let wanted = super::wanted_among(shared, device, &modes);
        *shared.vdd_prepared.lock() = Some(super::PreparedModes {
            device,
            settled: wanted.map(|wanted| wanted.mode),
            modes: crate::vdd_settings::both_ways(modes),
        });
    }

    /// The driver reads its file only when it is turned on: with every size
    /// in it both ways up, a turn is a change of size.
    #[test]
    fn the_file_for_the_driver_has_every_size_both_ways_up() {
        let dir = std::env::temp_dir().join(format!("vdd-both-ways-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, record) = (dir.join("vdd_settings.xml"), dir.join("pin.txt"));
        let shared = SharedControl::new(0, 1);
        for connected in [false, true] {
            if connected {
                connect_ipad(&shared, 7, (1488, 2266));
            }
            super::write_modes(&shared, &path, &record, true, None, false).unwrap();
            super::log_written_modes(&shared);
            assert!(shared.vdd_prepared.try_lock().is_some());
            let file = std::fs::read_to_string(&path).unwrap();
            let numbers = |tag: &str| {
                let tag = format!("<{tag}>");
                let values = file.split(&tag).skip(1);
                let number = |text: &str| text.split('<').next().unwrap().parse::<u32>();
                values.map(|text| number(text).unwrap()).collect::<Vec<_>>()
            };
            let sizes = numbers("width").into_iter().zip(numbers("height"));
            let sizes: Vec<_> = sizes.collect();
            let modes = super::connected_vdd_modes(&shared)
                .map_or_else(crate::vdd_settings::default_modes, |(_, modes)| modes);
            assert_eq!(sizes.len(), 2 * modes.len(), "{sizes:?}");
            for mode in modes {
                assert!(sizes.contains(&(mode.width, mode.height)), "{mode}");
                assert!(sizes.contains(&(mode.height, mode.width)), "{mode}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn at(width: u32, height: u32) -> crate::vdd_settings::VddMode {
        crate::vdd_settings::VddMode {
            width,
            height,
            refresh_hz: 60,
        }
    }

    static GATE: (std::sync::Mutex<bool>, std::sync::Condvar) =
        (std::sync::Mutex::new(false), std::sync::Condvar::new());

    fn gated_write(path: &std::path::Path, text: &str) -> std::io::Result<()> {
        let mut open = GATE.0.lock().unwrap();
        while !*open {
            open = GATE.1.wait(open).unwrap();
        }
        drop(open);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(path, text)
    }

    /// Review r10: a choice saved from the window's thread (a click) returns
    /// without touching the disk, and the memory's lock is free meanwhile;
    /// quitting writes the latest.
    #[test]
    fn choices_are_saved_off_the_calling_thread_and_written_at_quit() {
        let dir = std::env::temp_dir().join(format!("vdd-choice-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(crate::vdd_settings::RESOLUTION_RECORD);
        let shared = streaming_second_screen();
        {
            let mut memory = shared.vdd_resolutions.lock();
            memory.path = Some(path.clone());
            memory.saver = Arc::new(crate::vdd_settings::RecordSaver::with_writer(gated_write));
        }
        let started = Instant::now();
        super::choose_vdd_resolution(&shared, (1510, 992));
        super::choose_vdd_resolution(&shared, (1700, 1116));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!path.exists(), "nothing written on the calling thread");
        assert!(
            shared.vdd_resolutions.try_lock().is_some(),
            "the lock is free"
        );
        assert!(super::vdd_resolution_menu(&shared).is_some());

        *GATE.0.lock().unwrap() = true;
        GATE.1.notify_all();
        second_screen::finish_saving(&shared);
        let written = crate::vdd_settings::ResolutionChoices::load(&path);
        assert_eq!(written.chosen(7), Some((1700, 1116)), "the latest");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The second screen of iPad 7 (2266x1488) is on, in its own size.
    fn streaming_second_screen() -> SharedControl {
        let shared = SharedControl::new(0, 1);
        connect_ipad(&shared, 7, (1488, 2266));
        prepare_for_connected(&shared);
        *shared.vdd_output.lock() = Some("virtual".into());
        shared
    }

    /// Review r8: the app shows the size the second screen's duplication
    /// starts at, also when a settle changed it before capture started.
    #[test]
    fn the_app_shows_the_size_duplication_starts_at() {
        let shared = streaming_second_screen();
        shared.vdd_live.lock().size = Some((2266, 1488));
        let live = Publisher::live(&shared);
        super::note_vdd_size(live, "virtual", (1510, 992));
        assert_eq!(
            super::vdd_resolution_menu(&shared).unwrap().current,
            (1510, 992)
        );
        super::note_vdd_size(live, "other", (800, 600));
        assert_eq!(
            super::vdd_resolution_menu(&shared).unwrap().current,
            (1510, 992)
        );
    }

    /// Review r4, r8, r12: a click on each kind of entry. The saved size the
    /// display is at does nothing; a size the list offers (the saved one
    /// included) is saved and asks the second screen's thread to settle
    /// again; the size the display is at that the list lacks (set in
    /// Windows' display settings) is shown but not offered: a click on it
    /// does nothing and saves nothing.
    #[test]
    fn a_click_on_each_kind_of_entry() {
        use super::Click;
        let menu = |shared: &SharedControl| super::vdd_resolution_menu(shared).unwrap();
        let chosen = |shared: &SharedControl| shared.vdd_resolutions.lock().choices.chosen(7);
        let asked = |shared: &SharedControl| second_screen::settle_queued(shared);
        let base = crate::vdd_settings::modes_for_client(1488, 2266, 60);
        // Streaming at `at_size`, with `saved` saved (the panel's own if none).
        let start = |saved: Option<(u32, u32)>, at_size| {
            let shared = streaming_second_screen();
            if let Some(saved) = saved {
                assert!(shared.vdd_resolutions.lock().choose(7, &base, saved));
            }
            shared.vdd_live.lock().size = Some(at_size);
            shared
        };

        // The saved size, which the display is at.
        let shared = start(Some((1510, 992)), (1510, 992));
        assert_eq!(menu(&shared).click((1510, 992)), Click::Nothing);
        super::click_vdd_resolution(&shared, (1510, 992));
        assert_eq!(
            (chosen(&shared), asked(&shared)),
            (Some((1510, 992)), false)
        );

        // Windows Settings put the display at 1920x1080; the saved size is
        // the panel's own. Clicking it settles again.
        let shared = start(None, (1920, 1080));
        assert_eq!(
            menu(&shared).click((2266, 1488)),
            Click::Choose((2266, 1488))
        );
        super::click_vdd_resolution(&shared, (2266, 1488));
        assert_eq!((chosen(&shared), asked(&shared)), (None, true));

        // The saved 1700x1116 was refused, the display is at its own size:
        // clicking that saves it; another listed size too.
        let shared = start(Some((1700, 1116)), (2266, 1488));
        super::click_vdd_resolution(&shared, (2266, 1488));
        assert_eq!((chosen(&shared), asked(&shared)), (None, true));
        super::click_vdd_resolution(&shared, (914, 600));
        assert_eq!(chosen(&shared), Some((914, 600)));

        // At a size the list lacks: shown, but a click on it does nothing.
        let shared = start(Some((1510, 992)), (800, 600));
        assert_eq!(menu(&shared).odd, Some((800, 600)));
        assert_eq!(menu(&shared).click((800, 600)), Click::Nothing);
        super::click_vdd_resolution(&shared, (800, 600));
        assert_eq!(
            (chosen(&shared), asked(&shared)),
            (Some((1510, 992)), false)
        );
        assert_eq!(
            super::connected_vdd_modes(&shared).unwrap().1,
            base,
            "not offered"
        );
        // Any listed size settles to it.
        assert_eq!(menu(&shared).click((1510, 992)), Click::Choose((1510, 992)));
        super::click_vdd_resolution(&shared, (1510, 992));
        assert!(asked(&shared));
    }

    /// Review r2: while the second screen is on, the app shows the size it
    /// is at, also when the driver refused the chosen one; while it is off,
    /// the size the next start asks for.
    #[test]
    fn the_app_shows_the_size_the_second_screen_is_at() {
        let shared = SharedControl::new(0, 1);
        assert_eq!(super::vdd_resolution_menu(&shared), None, "no iPad");
        connect_ipad(&shared, 7, (1488, 2266));
        prepare_for_connected(&shared);
        let modes = super::connected_vdd_modes(&shared).unwrap().1;
        let sizes = crate::vdd_settings::sizes(&modes);
        assert!(shared
            .vdd_resolutions
            .lock()
            .choose(7, &modes, (1700, 1116)));
        let menu = || {
            let menu = super::vdd_resolution_menu(&shared).unwrap();
            (menu.sizes, menu.current)
        };
        assert_eq!(
            menu(),
            (sizes.clone(), (1700, 1116)),
            "off: what is asked for"
        );

        // On, but settled on the panel's own: the driver refused 1700x1116.
        *shared.vdd_output.lock() = Some("virtual".into());
        shared.vdd_live.lock().size = Some((2266, 1488));
        assert_eq!(menu(), (sizes.clone(), (2266, 1488)));
        // At a size the list lacks: listed, and shown.
        shared.vdd_live.lock().size = Some((800, 600));
        let mut with = sizes.clone();
        with.push((800, 600));
        assert_eq!(menu(), (with, (800, 600)));
        // At the chosen size.
        shared.vdd_live.lock().size = Some((1700, 1116));
        assert_eq!(menu(), (sizes.clone(), (1700, 1116)));
        // Off again.
        *shared.vdd_output.lock() = None;
        shared.vdd_live.lock().size = Some((2266, 1488));
        assert_eq!(menu(), (sizes, (1700, 1116)));
    }

    /// Review r1: the mode to settle a starting second screen on is read
    /// when it attached, so a size picked meanwhile counts.
    #[test]
    fn the_wanted_mode_is_the_latest_choice() {
        let shared = SharedControl::new(0, 1);
        connect_ipad(&shared, 7, (1488, 2266));
        assert_eq!(super::wanted_vdd(&shared), None, "nothing written");
        prepare_for_connected(&shared);
        assert_eq!(super::wanted_vdd(&shared), Some(at(2266, 1488)));
        super::choose_vdd_resolution(&shared, (914, 600));
        assert_eq!(super::wanted_vdd(&shared), Some(at(914, 600)));
    }

    #[test]
    fn a_viewer_arriving_after_idle_is_not_taken_for_a_wedge() {
        use crate::supervisor::{wedge_reason_at, Machine};
        use std::sync::atomic::Ordering;
        let mut machine = Machine::new(1);
        let start_ms = 1_000_000;
        let arrival_ms = start_ms + 17_458;

        // Without idle heartbeats (the previous loop): only the loop stamp
        // advanced while nobody watched.
        let stale = SharedControl::new(0, 1);
        startup_heartbeat(&stale, start_ms);
        stale
            .hb_capture_loop_ms
            .store(arrival_ms, Ordering::Relaxed);
        connect_viewer(&stale);
        let reason = wedge_reason_at(&stale, &mut machine, arrival_ms).unwrap();
        assert!(reason.starts_with("no captured frame"), "{reason}");
        // The first keepalive refreshes the frame stamp before the encoder
        // has output anything.
        stale
            .hb_capture_frame_ms
            .store(arrival_ms, Ordering::Relaxed);
        let reason = wedge_reason_at(&stale, &mut machine, arrival_ms).unwrap();
        assert!(reason.starts_with("encoder silent"), "{reason}");

        // With idle heartbeats the arrival is healthy at every step.
        let idle = SharedControl::new(0, 1);
        startup_heartbeat(&idle, start_ms);
        let mut now = start_ms;
        while now < arrival_ms {
            now += 50;
            idle_heartbeat(&idle, now);
        }
        connect_viewer(&idle);
        assert_eq!(wedge_reason_at(&idle, &mut machine, arrival_ms), None);
        idle.hb_capture_frame_ms
            .store(arrival_ms + 10, Ordering::Relaxed);
        assert_eq!(wedge_reason_at(&idle, &mut machine, arrival_ms + 10), None);
    }

    #[test]
    fn a_viewer_arriving_during_access_lost_recovery_is_not_taken_for_a_wedge() {
        use crate::supervisor::{wedge_reason_at, Machine};
        let mut machine = Machine::new(1);
        let shared = SharedControl::new(0, 1);
        let start_ms = 1_000_000;
        startup_heartbeat(&shared, start_ms);
        // Six seconds of 50 ms polls between DuplicateOutput retries.
        let mut now = start_ms;
        while now < start_ms + 6_000 {
            now += 50;
            assert!(!recovery_poll(&shared, now, Duration::from_secs(6)));
        }
        // A viewer registers 30 ms after a poll, before the next one.
        connect_viewer(&shared);
        assert_eq!(wedge_reason_at(&shared, &mut machine, now + 30), None);
        // The next poll resends the last picture to it.
        assert!(recovery_poll(&shared, now + 50, Duration::from_secs(6)));
    }

    /// A viewer back within the second screen's grace period finds a static
    /// picture that DXGI reports no change to. Its session's keyframe request
    /// is answered at the next acquire timeout, not at the next keepalive.
    #[test]
    fn a_keyframe_request_on_a_static_display_is_answered_at_once() {
        let ms = Duration::from_millis;
        let first_resend = |requested: bool, seen_image: bool| {
            (0..)
                .map(|poll| ms(10 + 16 * poll))
                .find(|&since_send| keepalive_due(since_send, requested, seen_image))
                .unwrap()
        };
        assert_eq!(first_resend(false, true), ms(762));
        assert!(first_resend(true, true) <= KEYFRAME_RESEND + ms(16));
        // Before the display's first image only the black placeholder exists;
        // the keepalive sends it on the mirror, and never on the second screen.
        assert_eq!(first_resend(true, false), ms(762));
    }

    #[test]
    fn an_unwatched_desktop_is_acquired_once_a_second_and_never_encoded() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut gate = IdleGate::new();
        // The first frame opens the encoder even with nobody connected.
        assert_eq!(gate.wait_before_acquire(false, start), Duration::ZERO);
        assert_eq!(gate.on_frame(false, start), FrameUse::Publish);
        assert_eq!(gate.wait_before_acquire(false, start + ms(400)), ms(600));
        assert_eq!(
            gate.wait_before_acquire(false, start + IDLE_REFRESH),
            Duration::ZERO
        );
        assert_eq!(gate.on_frame(false, start + IDLE_REFRESH), FrameUse::Cache);
        // A viewer is served at once.
        assert_eq!(
            gate.wait_before_acquire(true, start + IDLE_REFRESH),
            Duration::ZERO
        );
        assert_eq!(gate.on_frame(true, start + IDLE_REFRESH), FrameUse::Publish);
    }

    /// DXGI semantics: a desktop change is reported by exactly one
    /// AcquireNextFrame; later acquires time out until the next change. The
    /// loop below mirrors the capture loop's use of the gate, with the idle
    /// keepalive resending the cache when an acquire times out.
    #[test]
    fn a_new_viewer_gets_the_current_desktop_after_an_idle_change() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let (mut image, mut pending) = (1u32, true);
        let mut cache = 0u32;
        let mut first_sent = None;
        let mut gate = IdleGate::new();
        let mut t = 0u64;
        while t < 6_000 && first_sent.is_none() {
            // A change lands right after the 2 s refresh, then the desktop
            // stays still until a viewer connects at 5 s.
            if t >= 2_000 && image == 1 {
                image = 2;
                pending = true;
            }
            if t >= 2_100 && image == 2 {
                image = 3;
                pending = true;
            }
            let watching = t >= 5_000;
            let wait = gate.wait_before_acquire(watching, at(t));
            if !wait.is_zero() {
                // The loop wakes early when a viewer arrives.
                t = (t + wait.as_millis() as u64).min(t.max(5_000));
                continue;
            }
            if pending {
                pending = false;
                cache = image;
                if gate.on_frame(watching, at(t)) == FrameUse::Publish && watching {
                    first_sent = Some(image);
                }
            } else if watching {
                first_sent = Some(cache);
            }
            t += 8;
        }
        assert_eq!(first_sent, Some(3));
    }

    use super::*;
    use std::cell::Cell;

    /// Rounds that each work for `work` and then sleep 310 us longer than
    /// asked, as Windows does, and how many of them began in ten seconds.
    fn rounds_in_ten_seconds(fps: u32, work: impl Fn(u32) -> Duration) -> u32 {
        let (mut pace, budget) = (Pace::default(), frame_budget_for(fps));
        let start = Instant::now();
        let (mut now, mut rounds) = (start, 0);
        while now < start + Duration::from_secs(10) {
            let began = now;
            now += work(rounds);
            let wait = pace.wait(began, now, budget);
            if !wait.is_zero() {
                now += wait + Duration::from_micros(310);
            }
            rounds += 1;
        }
        rounds
    }

    #[test]
    fn a_sleep_that_runs_long_costs_no_pictures() {
        for fps in [30, 60, 90, 120] {
            let rounds = rounds_in_ten_seconds(fps, |_| Duration::from_millis(3));
            assert!(
                (fps * 10..=fps * 10 + 2).contains(&rounds),
                "{fps}: {rounds}"
            );
        }
    }

    #[test]
    fn a_late_round_is_followed_by_no_burst() {
        let budget = frame_budget_for(120);
        let start = Instant::now();
        let ms = |ms| start + Duration::from_millis(ms);
        let mut pace = Pace::default();
        assert_eq!(
            pace.wait(ms(0), ms(3), budget),
            budget - Duration::from_millis(3)
        );
        // 40 ms of work: what was missed stays missed.
        assert_eq!(pace.wait(ms(9), ms(49), budget), Duration::ZERO);
        let whole = budget - Duration::from_millis(3);
        assert_eq!(pace.wait(ms(49), ms(52), budget), whole);
        // Nobody watched for a while.
        assert_eq!(pace.wait(ms(5000), ms(5003), budget), whole);
        // The rate went down to 60, and up again.
        let slower = frame_budget_for(60);
        let wait = pace.wait(ms(5009), ms(5012), slower);
        assert!(wait > budget && wait <= slower, "{wait:?}");
        assert!(pace.wait(ms(5012) + wait, ms(5015) + wait, budget) <= whole);
    }

    #[test]
    fn a_pc_that_is_too_slow_works_without_a_wait() {
        let rounds = rounds_in_ten_seconds(120, |_| Duration::from_millis(15));
        assert_eq!(rounds, 667);
        // One slow round in ten costs only itself.
        let rounds = rounds_in_ten_seconds(120, |n| {
            Duration::from_millis(if n % 10 == 0 { 12 } else { 3 })
        });
        assert!(rounds >= 1198, "{rounds}");
    }

    /// The LUIDs of the hybrid laptop of the 0.3.4 beta report.
    pub(crate) const NVIDIA: crate::gpu_preference::AdapterId = (0, 0x14c81);
    const AMD: crate::gpu_preference::AdapterId = (0, 0x12d2d);

    /// That laptop: the app capturing on NVIDIA, the screen where Windows
    /// put it, on the AMD iGPU (`moved`) or on NVIDIA.
    pub(crate) fn hybrid_laptop(moved: bool) -> crate::gpu_preference::GpuFacts {
        use crate::gpu_preference::{Adapter, GpuFacts};
        GpuFacts {
            adapters: vec![
                Adapter {
                    id: NVIDIA,
                    name: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
                },
                Adapter {
                    id: AMD,
                    name: "AMD Radeon 780M Graphics".into(),
                },
            ],
            power_saving: Some(AMD),
            high_performance: Some(NVIDIA),
            screens: vec![(r"\\.\DISPLAY1".into(), if moved { AMD } else { NVIDIA })],
        }
    }

    fn screen_on_amd() -> crate::gpu_preference::GpuFacts {
        hybrid_laptop(true)
    }

    fn nvidia() -> crate::gpu_preference::Adapter {
        hybrid_laptop(false).adapters[0].clone()
    }

    /// The mirror refused on that laptop after Windows moved its screen to
    /// the iGPU, with the display configuration read now saying so too.
    pub(crate) fn refuse_moved_mirror(shared: &SharedControl) {
        second_screen::set_facts(shared, Some(screen_on_amd()));
        note_gpu_refused(shared, r"\\.\DISPLAY1", Some(screen_on_amd()), Some(NVIDIA));
    }

    /// The mirror's refusals with the screen on another card block it and
    /// name the card for the notice; a capture that works again unblocks it
    /// and drops the diagnosis, and the next refusal names the card again.
    #[test]
    fn a_refused_mirror_blocks_it_and_names_the_card_until_it_works_again() {
        use crate::gpu_preference::Preference;
        let shared = SharedControl::new(9876, 15_000_000);
        note_mirror_works(&shared, Some(&nvidia()));
        note_gpu_refused(
            &shared,
            r"\\.\DISPLAY1",
            Some(screen_on_amd()),
            Some(NVIDIA),
        );
        assert!(second_screen::mirror_refused(&shared));
        let diagnosis = shared.gpu_diagnosis.lock().clone().unwrap();
        assert_eq!(diagnosis.screen_gpu, "AMD Radeon 780M Graphics");
        assert_eq!(diagnosis.preference, Some(Preference::PowerSaving));
        note_mirror_works(&shared, Some(&nvidia()));
        assert!(!second_screen::mirror_refused(&shared));
        assert_eq!(*shared.gpu_diagnosis.lock(), None, "the notice has no card");
        note_gpu_refused(
            &shared,
            r"\\.\DISPLAY1",
            Some(screen_on_amd()),
            Some(NVIDIA),
        );
        assert_eq!(
            shared.gpu_diagnosis.lock().as_ref().unwrap().screen_gpu,
            "AMD Radeon 780M Graphics"
        );
    }

    /// Every PC where Mirror works: its captures never block anything or
    /// set a notice. Nor does a refusal of the virtual second screen.
    #[test]
    fn a_working_mirror_or_a_refused_second_screen_never_blocks_the_mirror() {
        let shared = SharedControl::new(9876, 15_000_000);
        for _ in 0..3 {
            note_mirror_works(&shared, Some(&nvidia()));
        }
        assert!(!second_screen::mirror_refused(&shared));
        assert_eq!(*shared.gpu_diagnosis.lock(), None);
        note_gpu_refused(&shared, r"\\.\DISPLAY9", None, None);
        note_gpu_refused(&shared, r"\\.\DISPLAY1", Some(screen_on_amd()), None);
        assert!(!second_screen::mirror_refused(&shared));
    }

    /// Review round 1: DXGI_ERROR_UNSUPPORTED also comes while the desktop
    /// changes mode. A refusal of the mirror blocks nothing unless the
    /// display configuration wires its screen to another card than the one
    /// capture runs on: not without it, nor with the screen on that card.
    #[test]
    fn a_refused_mirror_without_a_card_mismatch_blocks_nothing() {
        let shared = SharedControl::new(9876, 15_000_000);
        note_gpu_refused(&shared, r"\\.\DISPLAY1", None, Some(NVIDIA));
        assert!(!second_screen::mirror_refused(&shared), "no facts");
        note_gpu_refused(
            &shared,
            r"\\.\DISPLAY1",
            Some(hybrid_laptop(false)),
            Some(NVIDIA),
        );
        assert!(!second_screen::mirror_refused(&shared), "the same card");
        note_gpu_refused(&shared, r"\\.\DISPLAY1", Some(screen_on_amd()), Some(AMD));
        assert!(
            !second_screen::mirror_refused(&shared),
            "captured on its card"
        );
    }

    /// Review round 1: two cards of one model. The screen moves back to the
    /// app's card, which changes no name: a mirror that works drops the
    /// notice's diagnosis all the same.
    #[test]
    fn a_working_mirror_drops_the_notice_with_two_cards_of_one_model() {
        use crate::gpu_preference::{Adapter, GpuFacts};
        const MODEL: &str = "AMD Radeon RX 7600";
        let (app, other) = ((0, 0x100), (0, 0x200));
        let facts = GpuFacts {
            adapters: vec![
                Adapter {
                    id: app,
                    name: MODEL.into(),
                },
                Adapter {
                    id: other,
                    name: MODEL.into(),
                },
            ],
            power_saving: None,
            high_performance: None,
            screens: vec![(r"\\.\DISPLAY1".into(), other)],
        };
        let shared = SharedControl::new(9876, 15_000_000);
        let card = facts.adapters[0].clone();
        note_mirror_works(&shared, Some(&card));
        note_gpu_refused(&shared, r"\\.\DISPLAY1", Some(facts), Some(app));
        assert!(second_screen::mirror_refused(&shared));
        assert_eq!(
            shared.gpu_diagnosis.lock().as_ref().unwrap().screen_gpu,
            MODEL
        );
        note_mirror_works(&shared, Some(&card));
        assert_eq!(*shared.gpu_diagnosis.lock(), None, "the notice has no card");
        assert!(!second_screen::mirror_refused(&shared));
    }

    #[test]
    fn slow_virtual_attach_keeps_watchdog_alive_without_hiding_a_stall() {
        let shared = SharedControl::new(9876, 15_000_000);
        let mut machine = crate::supervisor::Machine::new(1);
        let start = Instant::now();
        let elapsed = Cell::new(Duration::ZERO);
        let before = vec!["primary".to_string(), "physical-secondary".to_string()];
        let result = wait_for_virtual_output(
            &before,
            Duration::from_secs(VDD_ATTACH_TIMEOUT_DEFAULT_SECS),
            || {
                startup_heartbeat(&shared, 1_000 + elapsed.get().as_millis() as u64);
                let mut outputs = vec![out("primary", 0, 0), out("physical-secondary", 1920, 0)];
                if elapsed.get() >= Duration::from_secs(25) {
                    outputs.push(out("virtual", -1920, 0));
                }
                Some(outputs)
            },
            || start + elapsed.get(),
            |duration| {
                elapsed.set(elapsed.get() + duration);
                assert!(
                    crate::supervisor::wedge_reason_at(
                        &shared,
                        &mut machine,
                        1_000 + elapsed.get().as_millis() as u64
                    )
                    .is_none(),
                    "driver startup must not trip the 3s/5s watchdogs"
                );
            },
            || false,
        );
        let AttachResult::Attached(output) = result else {
            panic!("virtual display did not attach")
        };
        assert_eq!(output.device_name, "virtual");
        // The driver stalls now. The supervisor looks every 250 ms; a longer
        // gap between looks is a sleeping PC, not a stall.
        let stalled = 1_000 + elapsed.get().as_millis() as u64;
        let mut now = stalled;
        while now < stalled + 3_000 {
            now += 250;
            assert!(crate::supervisor::wedge_reason_at(&shared, &mut machine, now).is_none());
        }
        assert!(
            crate::supervisor::wedge_reason_at(&shared, &mut machine, now + 250)
                .unwrap()
                .contains("capture loop silent"),
            "the normal watchdog must still detect a stalled driver"
        );
    }

    #[test]
    fn virtual_attach_timeout_stays_bounded_and_cancellation_wins() {
        let start = Instant::now();
        let elapsed = Cell::new(Duration::ZERO);
        let timeout = Duration::from_secs(VDD_ATTACH_TIMEOUT_DEFAULT_SECS);
        let result = wait_for_virtual_output(
            &[],
            timeout,
            || Some(Vec::new()),
            || start + elapsed.get(),
            |duration| elapsed.set(elapsed.get() + duration),
            || false,
        );
        assert!(matches!(result, AttachResult::TimedOut));
        assert!(elapsed.get() >= timeout && elapsed.get() < timeout + VDD_POLL_INTERVAL);

        let cancelled_at = Cell::new(false);
        let result = wait_for_virtual_output(
            &[],
            timeout,
            || {
                if cancelled_at.get() {
                    None
                } else {
                    Some(Vec::new())
                }
            },
            || start + elapsed.get(),
            |duration| {
                elapsed.set(elapsed.get() + duration);
                cancelled_at.set(true);
            },
            || false,
        );
        assert!(matches!(result, AttachResult::Cancelled));
    }

    /// The iPad left 5 s into the wait on a PC whose display never came, as
    /// it did every 11 s on a 0.3.2 hybrid laptop: one snapshot, not one per
    /// retry, and none for a restart right after the Enable.
    #[test]
    fn a_cancelled_attach_logs_one_snapshot_per_launch() {
        let logged = std::sync::atomic::AtomicBool::new(false);
        assert!(!snapshot_cancelled_attach(
            Duration::from_millis(300),
            &logged
        ));
        assert!(snapshot_cancelled_attach(Duration::from_secs(5), &logged));
        assert!(!snapshot_cancelled_attach(Duration::from_secs(5), &logged));
    }

    fn out(name: &str, left: i32, top: i32) -> OutputInfo {
        OutputInfo {
            adapter_index: 0,
            output_index: 0,
            device_name: name.to_string(),
            width: 1920,
            height: 1080,
            left,
            top,
            is_primary: left == 0 && top == 0,
            adapter_name: "Test GPU".to_string(),
            adapter_id: (0, 1),
        }
    }

    /// A lost duplication after a display was unplugged or plugged back in,
    /// or after its adapter restarted, is opened afresh from the stage.
    #[test]
    fn a_lost_duplication_reopens_when_the_target_moved() {
        let (one, two) = (r"\\.\DISPLAY1", r"\\.\DISPLAY2");
        let both = vec![out(one, 0, 0), out(two, 1920, 0)];
        let chosen = CaptureTarget::Output(two.to_string());
        // A UAC prompt or a mode change: same output, same adapter.
        assert!(!target_moved(&both, &chosen, &both[1]));
        assert!(!target_moved(&both, &CaptureTarget::PrimaryAuto, &both[0]));
        // The chosen display was unplugged: capture falls back to the primary.
        let unplugged = vec![out(one, 0, 0)];
        assert!(target_moved(&unplugged, &chosen, &both[1]));
        // It is back while the primary is captured: return to it.
        assert!(target_moved(&both, &chosen, &unplugged[0]));
        // Same name on an adapter that restarted, or moved to the other card
        // of a dock or hybrid laptop.
        let mut restarted = both.clone();
        restarted[1].adapter_id = (0, 2);
        assert!(target_moved(&restarted, &chosen, &both[1]));
        // Nothing listed at all: no display is on.
        assert!(target_moved(&[], &CaptureTarget::PrimaryAuto, &both[0]));
    }

    /// Review r1 of #205: while the chosen display is missing, capture runs
    /// on the primary and checks at every loss whether it is back. The
    /// check logged resolve_target's warning each time.
    #[test]
    fn checking_for_a_missing_display_at_each_loss_logs_nothing() {
        use std::sync::{Arc, Mutex};
        struct Sink(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let out_log = Arc::new(Mutex::new(Vec::<u8>::new()));
        let writer = Arc::clone(&out_log);
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || Sink(Arc::clone(&writer)))
            .finish();
        let primary = out(r"\\.\DISPLAY1", 0, 0);
        let chosen = CaptureTarget::Output(r"\\.\DISPLAY2".to_string());
        let unplugged = vec![primary.clone()];
        crate::logging::prepare_log_capture();
        tracing::subscriber::with_default(subscriber, || {
            for _ in 0..20 {
                assert!(!target_moved(&unplugged, &chosen, &primary));
            }
        });
        let log = String::from_utf8(out_log.lock().unwrap().clone()).unwrap();
        assert!(log.is_empty(), "{log}");
    }

    /// Field, 0.3.4 and the 0.3.5 beta: a static second screen lost its
    /// duplication, had it back in 3 ms, and 5 s later the watchdog restarted
    /// the pipeline under the viewer ("no captured frame for 5039ms with a
    /// client connected"). A re-created duplication delivers no image while
    /// nothing on the screen changes, and keepalives waited for one.
    #[test]
    fn a_static_second_screen_keeps_its_picture_after_a_lost_duplication() {
        use std::sync::atomic::Ordering::Relaxed;
        let shared = SharedControl::new(0, 1);
        connect_viewer(&shared);
        let mut machine = crate::supervisor::Machine::new(1);
        let mut picture = Picture::default();
        // Before its first image the second screen sends nothing.
        assert!(!keepalive_allowed(picture.real(), true));
        picture.seen_image = true;
        picture.cached();
        // Lost, and re-created at the same size.
        let lost = Instant::now();
        picture.recreated(lost);
        assert!(!frame_has_image(0, picture.seen_image));
        let start = 100_000;
        let mut sent = start;
        shared.hb_capture_frame_ms.store(start, Relaxed);
        shared.hb_encode_frame_ms.store(start, Relaxed);
        let mut resends = 0;
        // Ten seconds of acquire timeouts on the unchanged screen.
        for now in (start..start + 10_000).step_by(50) {
            shared.hb_capture_loop_ms.store(now, Relaxed);
            let since_send = Duration::from_millis(now - sent);
            if keepalive_due(since_send, false, picture.real())
                && keepalive_allowed(picture.real(), true)
            {
                sent = now;
                resends += 1;
                shared.hb_capture_frame_ms.store(now, Relaxed);
                shared.hb_encode_frame_ms.store(now, Relaxed);
            }
            assert_eq!(
                crate::supervisor::wedge_reason_at(&shared, &mut machine, now),
                None
            );
            let elapsed = Duration::from_millis(now - start);
            assert!(!picture.held_too_long(lost + elapsed, true));
        }
        assert!(resends >= 12, "{resends} keepalives in 10 s");
        // A new image ends the hold.
        picture.cached();
        assert!(!picture.held_too_long(lost + PICTURE_HOLD, true));
        // A new resolution leaves only black to resend: the second screen
        // waits for the new duplication's first image again.
        picture.recreated(lost);
        picture.resized();
        assert!(!keepalive_allowed(picture.real(), true));
        assert!(keepalive_allowed(picture.real(), false), "the mirror");
        picture.seen_image = true;
        picture.cached();
        assert!(keepalive_allowed(picture.real(), true));
    }

    /// Review r1 of #205: resending the cached picture hid a virtual display
    /// that sends no frames after its duplication was re-created, and the
    /// picture would stay frozen for good. After [`PICTURE_HOLD`] the stage
    /// opens it again without the cached picture, and the watchdog restarts
    /// the pipeline 5 s later if it is still dark, as before. The mirror
    /// keeps resending: it is never dark.
    #[test]
    fn a_second_screen_dark_after_a_lost_duplication_is_reopened_then_judged() {
        use std::sync::atomic::Ordering::Relaxed;
        let shared = SharedControl::new(0, 1);
        connect_viewer(&shared);
        let mut machine = crate::supervisor::Machine::new(1);
        let mut picture = Picture {
            seen_image: true,
            ..Picture::default()
        };
        picture.cached();
        let lost = Instant::now();
        picture.recreated(lost);
        // Lost again before any new image: the hold runs from the first.
        picture.recreated(lost + Duration::from_secs(5));
        let start = 100_000;
        let mut sent = start;
        shared.hb_capture_frame_ms.store(start, Relaxed);
        shared.hb_encode_frame_ms.store(start, Relaxed);
        let mut reopened_at = None;
        let mut wedge = None;
        for now in (start..start + 30_000).step_by(50) {
            shared.hb_capture_loop_ms.store(now, Relaxed);
            let at = lost + Duration::from_millis(now - start);
            assert!(!picture.held_too_long(at, false), "the mirror");
            if reopened_at.is_none() && picture.held_too_long(at, true) {
                // The stage opens it again: a fresh loop, nothing cached.
                reopened_at = Some(now);
                picture = Picture::default();
            }
            let since_send = Duration::from_millis(now - sent);
            if keepalive_due(since_send, false, picture.real())
                && keepalive_allowed(picture.real(), true)
            {
                sent = now;
                shared.hb_capture_frame_ms.store(now, Relaxed);
                shared.hb_encode_frame_ms.store(now, Relaxed);
            }
            if let Some(reason) = crate::supervisor::wedge_reason_at(&shared, &mut machine, now) {
                wedge = Some((now, reason));
                break;
            }
        }
        let reopened_at = reopened_at.expect("reopened");
        assert_eq!(reopened_at - start, PICTURE_HOLD.as_millis() as u64);
        let (at, reason) = wedge.expect("the watchdog judged the dark screen");
        assert!(reason.starts_with("no captured frame"), "{reason}");
        assert!(
            at - reopened_at <= 5_500,
            "{} ms after reopening",
            at - reopened_at
        );
    }

    /// The screens came back on 2 s into a 5 s retry wait. The picture comes
    /// back at the next look, not when the wait ends.
    #[test]
    fn a_display_coming_back_ends_the_no_display_wait() {
        use std::sync::atomic::Ordering::SeqCst;
        let shared = SharedControl::new(0, 1);
        shared.running.store(true, SeqCst);
        let generation = crate::supervisor::CURRENT_GENERATION.load(SeqCst);
        *shared.capture_block.lock() = Some(recovery::CaptureBlock::NoDisplay);
        // A paused clock: the wait's sleeps move it.
        let start = Instant::now();
        let elapsed = Cell::new(Duration::ZERO);
        let now = || start + elapsed.get();
        let sleep = |by: Duration| elapsed.set(elapsed.get() + by);
        let looks = Cell::new(0);
        let back = || {
            looks.set(looks.get() + 1);
            elapsed.get() >= Duration::from_millis(600)
        };
        assert!(wait_while_blocked_on(
            &shared,
            generation,
            Duration::from_secs(5),
            back,
            now,
            sleep
        ));
        // Looks at 250, 500 and 750 ms: back at the first look after 600.
        assert_eq!(elapsed.get(), Duration::from_millis(750));
        assert_eq!(looks.get(), 3);
        // An unlocked Mac is noticed as soon.
        #[cfg(target_os = "macos")]
        {
            *shared.capture_block.lock() = Some(recovery::CaptureBlock::SecureDesktop);
            elapsed.set(Duration::ZERO);
            let limit = Duration::from_secs(5);
            assert!(wait_while_blocked_on(
                &shared, generation, limit, back, now, sleep
            ));
            assert_eq!(elapsed.get(), Duration::from_millis(750));
        }
        // Other blocked states clear by the user's hand; nothing is polled.
        *shared.capture_block.lock() = Some(recovery::CaptureBlock::TooManyCaptureApps);
        elapsed.set(Duration::ZERO);
        looks.set(0);
        assert!(wait_while_blocked_on(
            &shared,
            generation,
            Duration::from_millis(600),
            || {
                looks.set(looks.get() + 1);
                true
            },
            now,
            sleep
        ));
        assert_eq!(elapsed.get(), Duration::from_millis(600));
        assert_eq!(looks.get(), 0);
    }

    /// Reading a frame back can hang in the driver past Stop or a restart.
    /// The next stream shows its own frame rate and size, and its watchdog
    /// hears only its own frames.
    #[test]
    fn a_retired_captures_late_frame_is_not_counted_for_the_live_stream() {
        use std::sync::atomic::Ordering::Relaxed;
        let shared = SharedControl::new(0, 1);
        let live = Publisher::live(&shared);
        assert!(note_frame(live, (1920, 1080)));
        shared.hb_capture_frame_ms.store(7, Relaxed);
        assert!(!note_frame(live.replaced(), (1080, 1920)));
        {
            let stats = live.stats.lock();
            assert_eq!(stats.capture_frame_count, 1);
            assert_eq!(stats.capture_resolution, (1920, 1080));
        }
        assert_eq!(shared.hb_capture_frame_ms.load(Relaxed), 7);
        assert!(note_frame(live, (1920, 1080)));
        assert_ne!(shared.hb_capture_frame_ms.load(Relaxed), 7);
    }

    #[test]
    fn primary_auto_picks_origin_output() {
        let outputs = vec![out(r"\\.\DISPLAY2", 2560, 0), out(r"\\.\DISPLAY1", 0, 0)];
        let idx = resolve_target(&outputs, &CaptureTarget::PrimaryAuto).unwrap();
        assert_eq!(outputs[idx].device_name, r"\\.\DISPLAY1");
    }

    #[test]
    fn known_output_is_selected() {
        let outputs = vec![out(r"\\.\DISPLAY1", 0, 0), out(r"\\.\DISPLAY3", 2560, 0)];
        let target = CaptureTarget::Output(r"\\.\DISPLAY3".to_string());
        let idx = resolve_target(&outputs, &target).unwrap();
        assert_eq!(outputs[idx].device_name, r"\\.\DISPLAY3");
    }

    #[test]
    fn unknown_output_falls_back_to_primary() {
        let outputs = vec![out(r"\\.\DISPLAY1", 0, 0), out(r"\\.\DISPLAY2", 2560, 0)];
        let target = CaptureTarget::Output(r"\\.\DISPLAY9".to_string());
        let idx = resolve_target(&outputs, &target).unwrap();
        assert!(outputs[idx].is_primary);
    }

    #[test]
    fn empty_outputs_returns_none() {
        assert!(resolve_target(&[], &CaptureTarget::PrimaryAuto).is_none());
    }

    #[test]
    fn picks_only_a_genuinely_new_non_primary_output() {
        // A real second monitor existed before we enabled the VDD; it must NOT be chosen.
        let before = vec![r"\\.\DISPLAY1".to_string(), r"\\.\DISPLAY2".to_string()];
        let now = vec![
            out(r"\\.\DISPLAY1", 0, 0),
            out(r"\\.\DISPLAY2", 2560, 0),
            out(r"\\.\DISPLAY3", -1920, 0), // freshly-attached VDD
        ];
        let chosen = pick_new_virtual_output(&before, &now).expect("new output");
        assert_eq!(chosen.device_name, r"\\.\DISPLAY3");
    }

    #[test]
    fn returns_none_when_only_preexisting_second_monitor_present() {
        // The VDD hasn't attached yet — must keep polling, never grab the existing DISPLAY2.
        let before = vec![r"\\.\DISPLAY1".to_string(), r"\\.\DISPLAY2".to_string()];
        let now = vec![out(r"\\.\DISPLAY1", 0, 0), out(r"\\.\DISPLAY2", 2560, 0)];
        assert!(pick_new_virtual_output(&before, &now).is_none());
    }

    #[test]
    fn ignores_a_new_primary_output() {
        // Even if a new output appears, the primary (origin) one is never the virtual display.
        let before: Vec<String> = vec![];
        let now = vec![out(r"\\.\DISPLAY1", 0, 0)];
        assert!(pick_new_virtual_output(&before, &now).is_none());
    }
}
