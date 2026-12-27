//! The ScreenCaptureKit side of macOS capture: an `SCStream` of one display
//! delivering `420v` IOSurface frames, and the capture loop that paces them
//! into the frame slot.
//!
//! Starting a stream needs the Screen Recording grant, so nothing here runs
//! in the test suite; the decisions it makes are in the parent module and
//! tested there. The real stream runs in the signed app.

use std::ffi::c_void;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_core_foundation::CGRect;
use objc2_core_graphics::{
    kCGDisplayStreamYCbCrMatrix_ITU_R_709_2, CGDisplayBounds, CGDisplayCopyDisplayMode,
    CGDisplayMode, CGPreflightScreenCaptureAccess,
};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_foundation::{NSArray, NSError, NSString};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCDisplay, SCShareableContent, SCStream,
    SCStreamConfiguration, SCStreamDelegate, SCStreamFrameInfoScreenRect, SCStreamFrameInfoStatus,
    SCStreamOutput, SCStreamOutputType,
};
use tracing::{info, warn};

use super::{
    classify_error, is_from_display, mailbox, next_step, resolve_start, CaptureFailure, Delivery,
    DisplayChoice, FrameStatus, Inbox, KeyPicture, Mailbox, Snapshot, SparsePacing, Step,
    StreamSettings, Surface, Worker, HEARTBEAT_SLICE, STARTUP_WAIT,
};
use crate::capture::{heartbeat, idle_heartbeat, FrameSlot, FrameUse, RawFrame};
use crate::control::SharedControl;
use crate::encoder::videotoolbox;
use crate::input::mac::display::DisplayBounds;
use crate::supervisor::Publisher;

/// How long ScreenCaptureKit may take to list displays or start.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// The loop wakes at least this often to keep heartbeats and see a stop.
const POLL: Duration = Duration::from_millis(50);

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMSampleBufferGetSampleAttachmentsArray(sample: *mut c_void, create: u8) -> *const c_void;
    fn CMSampleBufferGetImageBuffer(sample: *mut c_void) -> *mut c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
    fn CFDictionaryGetValue(dictionary: *const c_void, key: *const c_void) -> *const c_void;
    fn CFNumberGetValue(number: *const c_void, kind: isize, value: *mut c_void) -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGRectMakeWithDictionaryRepresentation(dictionary: *const c_void, rect: *mut CGRect)
        -> bool;
}

/// `kCFNumberSInt64Type`.
const CF_NUMBER_SINT64: isize = 4;

/// One delivery from ScreenCaptureKit.
pub struct Delivered {
    pub status: FrameStatus,
    /// Set for complete frames.
    pub surface: Option<Surface>,
    /// Where the captured content is, in global points.
    pub screen_rect: Option<DisplayBounds>,
    pub at: Instant,
}

/// Reads a sample buffer's frame status and screen rect.
///
/// # Safety
/// `sample` must be a valid `CMSampleBuffer`.
unsafe fn frame_info(sample: *mut c_void) -> Option<(FrameStatus, Option<DisplayBounds>)> {
    let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, 0);
    if attachments.is_null() || CFArrayGetCount(attachments) < 1 {
        return None;
    }
    let info = CFArrayGetValueAtIndex(attachments, 0);
    let key = |name: &NSString| name as *const NSString as *const c_void;
    let number = CFDictionaryGetValue(info, key(SCStreamFrameInfoStatus));
    let mut raw = 0i64;
    if number.is_null()
        || !CFNumberGetValue(number, CF_NUMBER_SINT64, (&mut raw as *mut i64).cast())
    {
        return None;
    }
    let rect_dictionary = CFDictionaryGetValue(info, key(SCStreamFrameInfoScreenRect));
    let mut rect = CGRect::default();
    let screen_rect = (!rect_dictionary.is_null()
        && CGRectMakeWithDictionaryRepresentation(rect_dictionary, &mut rect))
    .then(|| rect.into());
    Some((FrameStatus::from_raw(raw), screen_rect))
}

pub(super) fn failure_from(error: Option<&NSError>) -> CaptureFailure {
    let preflight = CGPreflightScreenCaptureAccess();
    match error {
        Some(error) => classify_error(
            &error.domain().to_string(),
            error.code() as i64,
            &error.localizedDescription().to_string(),
            preflight,
        ),
        None if !preflight => CaptureFailure::PermissionDenied,
        None => CaptureFailure::Failed("ScreenCaptureKit gave no reason".into()),
    }
}

struct OutputIvars {
    deliveries: Mailbox<Delivered>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this class
    // implements no Drop.
    #[unsafe(super(NSObject))]
    #[name = "EternalMonitorCaptureOutput"]
    #[ivars = OutputIvars]
    struct CaptureOutput;

    unsafe impl NSObjectProtocol for CaptureOutput {}

    unsafe impl SCStreamOutput for CaptureOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind != SCStreamOutputType::Screen {
                return;
            }
            let raw = sample as *const CMSampleBuffer as *mut c_void;
            // SAFETY: ScreenCaptureKit lends a valid sample buffer for the
            // call; the surface is retained before it returns.
            let Some((status, screen_rect)) = (unsafe { frame_info(raw) }) else {
                return;
            };
            let surface = if status == FrameStatus::Complete {
                unsafe { Surface::retain(CMSampleBufferGetImageBuffer(raw)) }
            } else {
                None
            };
            // A full queue means the loop is behind: drop this delivery
            // rather than hold more of ScreenCaptureKit's buffers.
            self.ivars().deliveries.frame(Delivered {
                status,
                surface,
                screen_rect,
                at: Instant::now(),
            });
        }
    }

    unsafe impl SCStreamDelegate for CaptureOutput {
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _stream: &SCStream, error: &NSError) {
            // Never queued behind frames: the loop always sees it.
            self.ivars().deliveries.stop(failure_from(Some(error)));
        }
    }
);

impl CaptureOutput {
    fn new(deliveries: Mailbox<Delivered>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(OutputIvars { deliveries });
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

/// ScreenCaptureKit objects are immutable descriptions, usable from any
/// thread; this carries one out of a completion handler.
pub(crate) struct Sendable<T>(pub(super) T);
// SAFETY: see above.
unsafe impl<T> Send for Sendable<T> {}

/// Every display ScreenCaptureKit offers. Blocks for up to
/// `CALL_TIMEOUT`, so it only runs on a `Worker` thread.
pub(crate) fn shareable_displays() -> Snapshot<Sendable<Retained<SCDisplay>>> {
    let (tx, rx) = mpsc::channel();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: ScreenCaptureKit passes valid objects or null.
            let result = match unsafe { content.as_ref() } {
                Some(content) => Ok(unsafe { content.displays() }
                    .iter()
                    .map(|display| (unsafe { display.displayID() }, Sendable(display)))
                    .collect()),
                None => Err(failure_from(unsafe { error.as_ref() })),
            };
            let _ = tx.send(result);
        },
    );
    // SAFETY: the handler is a valid block of the declared type.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
    rx.recv_timeout(CALL_TIMEOUT).unwrap_or_else(|_| {
        Err(CaptureFailure::Failed(
            "ScreenCaptureKit did not list the displays in time".into(),
        ))
    })
}

/// Whether ScreenCaptureKit offers `display_id` for capture now. Blocks;
/// for a `Worker` thread.
pub fn display_listed(display_id: u32) -> Result<bool, CaptureFailure> {
    shareable_displays().map(|displays| displays.iter().any(|(id, _)| *id == display_id))
}

/// Starts a configured stream. Waits for the start in heartbeat slices.
pub(super) fn begin(stream: &SCStream, heartbeat: &mut dyn FnMut()) -> Result<(), CaptureFailure> {
    let (done_tx, done) = mpsc::channel();
    let handler = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: a valid error or null.
        let _ = done_tx.send(unsafe { error.as_ref() }.map(|error| failure_from(Some(error))));
    });
    // SAFETY: a configured stream and a valid block.
    unsafe { stream.startCaptureWithCompletionHandler(Some(&handler)) };
    let deadline = Instant::now() + CALL_TIMEOUT;
    let outcome = loop {
        match done.recv_timeout(HEARTBEAT_SLICE) {
            Ok(outcome) => break Some(outcome),
            Err(_) if Instant::now() >= deadline => break None,
            Err(_) => heartbeat(),
        }
    };
    match outcome {
        Some(None) => Ok(()),
        Some(Some(failure)) => Err(failure),
        None => Err(CaptureFailure::Failed(
            "ScreenCaptureKit did not start in time".into(),
        )),
    }
}

/// A running capture of one display. Stops when dropped.
pub struct ScreenStream {
    stream: Retained<SCStream>,
    _output: Retained<CaptureOutput>,
    _queue: DispatchRetained<DispatchQueue>,
    deliveries: Inbox<Delivered>,
}

impl ScreenStream {
    /// Starts capturing `display`, which ScreenCaptureKit already
    /// described. Waits for the start in heartbeat slices.
    pub fn start(
        settings: StreamSettings,
        display: &SCDisplay,
        heartbeat: &mut dyn FnMut(),
    ) -> Result<Self, CaptureFailure> {
        if !CGPreflightScreenCaptureAccess() {
            return Err(CaptureFailure::PermissionDenied);
        }
        // SAFETY: plain ScreenCaptureKit object setup with valid arguments.
        let (filter, config) = unsafe {
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                display,
                &NSArray::new(),
            );
            let config = SCStreamConfiguration::new();
            config.setWidth(settings.width as usize);
            config.setHeight(settings.height as usize);
            config.setMinimumFrameInterval(CMTime {
                value: 1,
                timescale: settings.fps as i32,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            });
            config.setPixelFormat(settings.pixel_format);
            config.setShowsCursor(settings.shows_cursor);
            config.setQueueDepth(settings.queue_depth as isize);
            // A second screen's desktop fills the device's picture; its shape
            // is that of the picture but for a pixel.
            config.setScalesToFit(true);
            config.setPreservesAspectRatio(false);
            config.setCaptureResolution(SCCaptureResolutionType::Best);
            // The decoder assumes BT.709.
            config.setColorMatrix(kCGDisplayStreamYCbCrMatrix_ITU_R_709_2);
            (filter, config)
        };
        let (mailbox, deliveries) = mailbox(4);
        let output = CaptureOutput::new(mailbox);
        let queue = DispatchQueue::new("com.sidebandstudio.eternalmonitor.capture", None);
        // SAFETY: as above; the output and queue outlive the stream (both
        // are held in `Self`).
        let stream = unsafe {
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(ProtocolObject::from_ref(&*output)),
            );
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    ProtocolObject::from_ref(&*output),
                    SCStreamOutputType::Screen,
                    Some(&queue),
                )
                .map_err(|error| failure_from(Some(&error)))?;
            stream
        };
        begin(&stream, heartbeat)?;
        Ok(Self {
            stream,
            _output: output,
            _queue: queue,
            deliveries,
        })
    }

    pub fn deliveries(&self) -> &Inbox<Delivered> {
        &self.deliveries
    }
}

impl Drop for ScreenStream {
    fn drop(&mut self) {
        // SAFETY: a started stream; no completion handler is needed.
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
    }
}

/// A display's current bounds (points) and backing size (pixels).
pub fn display_geometry(display_id: u32) -> (DisplayBounds, (u32, u32)) {
    let bounds: DisplayBounds = CGDisplayBounds(display_id).into();
    let mode = CGDisplayCopyDisplayMode(display_id);
    let pixels = match mode.as_deref() {
        Some(mode) => (
            CGDisplayMode::pixel_width(Some(mode)) as u32,
            CGDisplayMode::pixel_height(Some(mode)) as u32,
        ),
        None => (bounds.width as u32, bounds.height as u32),
    };
    (bounds, pixels)
}

/// How many pictures a second a display shows, 0 if macOS doesn't say.
/// Smoother doesn't plan for more.
fn display_rate(display_id: u32) -> u32 {
    let mode = CGDisplayCopyDisplayMode(display_id);
    CGDisplayMode::refresh_rate(mode.as_deref()).round() as u32
}

/// The picture is of `display_id` from now on: where the client's input lands.
fn publish_geometry(
    publisher: Publisher,
    display_id: u32,
    bounds: DisplayBounds,
    pixels: (u32, u32),
) {
    let mut geometry = publisher.shared.capture_geometry.lock();
    publisher.publish(|_| {
        publisher.shared.input_display.set(display_id);
        *geometry = Some(crate::input::CaptureGeometry {
            left: bounds.x as i32,
            top: bounds.y as i32,
            width: pixels.0,
            height: pixels.1,
        });
    });
}

/// Whether a display was given another size, not only another place.
fn resized(before: DisplayBounds, now: DisplayBounds) -> bool {
    (before.width, before.height) != (now.width, now.height)
}

/// Captures the chosen display into `slot` until the generation stops, or
/// the stream fails (returned as the stage's error, see
/// [`CaptureFailure::into_error`]). When the choice changes, the stream moves
/// to the new display within this generation. With nobody to capture for
/// there is no stream at all.
pub fn run_capture_loop(
    slot: &FrameSlot,
    shared: SharedControl,
    generation: u64,
    frame_number: &mut u64,
    choice: &mut dyn DisplayChoice,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // ScreenCaptureKit's display list is fetched off this thread; one
    // answer describes every display, the main one included.
    let content = Worker::spawn("display-lookup", |_| shareable_displays());
    let publisher = Publisher::new(&shared, generation);
    capture_from(content, slot, publisher, frame_number, choice)
}

/// [`run_capture_loop`] on the displays `content` lists.
pub(crate) fn capture_from(
    mut content: Worker<Snapshot<Sendable<Retained<SCDisplay>>>>,
    slot: &FrameSlot,
    publisher: Publisher,
    frame_number: &mut u64,
    choice: &mut dyn DisplayChoice,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (shared, generation) = (publisher.shared, publisher.generation);
    let empty = Arc::new(Vec::new());
    let keep_alive_shared = shared.clone();
    let mut keep_alive =
        move || idle_heartbeat(&keep_alive_shared, crate::clock::host_now_us() / 1000);
    let mut nobody = || crate::capture::mac_screen::nobody_to_capture_for(publisher);
    let stopping = || crate::capture::stopping(shared, generation);
    let error = |failure: CaptureFailure| failure.into_error(crate::capture::mac_screen::away());
    'stream: loop {
        let started = resolve_start(
            choice,
            &mut content,
            STARTUP_WAIT,
            &mut keep_alive,
            &mut nobody,
            &stopping,
        );
        let Some((display_id, display)) = started.map_err(error)? else {
            info!("Capture loop stopping before it captured anything");
            return Ok(());
        };
        let (mut bounds, pixels) = display_geometry(display_id);
        let screen = choice.picture(display_id).unwrap_or(pixels);
        let mut codec = videotoolbox::negotiated(shared);
        let pixels = videotoolbox::picture_for(shared, codec, screen);
        if pixels != screen {
            info!(
                ?screen,
                ?pixels,
                "The screen is too large for the encoder; capturing it smaller"
            );
        }
        let settings = StreamSettings::new(display_id, pixels, shared.effective_fps());
        let stream = match ScreenStream::start(settings, &display.0, &mut keep_alive) {
            Ok(stream) => stream,
            Err(CaptureFailure::DisplayNotFound(_))
                if choice.not_listed(display_id, Instant::now()) =>
            {
                continue 'stream;
            }
            Err(failure) => return Err(error(failure)),
        };
        info!(?settings, ?bounds, "ScreenCaptureKit capture started");
        publish_geometry(publisher, display_id, bounds, pixels);
        let hz = display_rate(display_id);
        publisher.publish(|_| shared.picture.lock().screen_shows(hz));

        let mut pacing = SparsePacing::new();
        let mut cached: Option<Surface> = None;
        let mut was_watching = false;
        let mut resumed = false;
        let publish = |surface: Surface, at: Instant, cached: bool, frame_number: &mut u64| {
            let (width, height) = surface.size();
            if !crate::capture::note_frame(publisher, (width, height)) {
                return;
            }
            *frame_number += 1;
            slot.publish(RawFrame {
                frame_number: *frame_number,
                timestamp: at,
                data: Arc::clone(&empty),
                width,
                height,
                cached,
                surface: Some(surface),
            });
        };
        loop {
            if stopping() {
                info!("Capture loop stopping (stop requested or generation superseded)");
                return Ok(());
            }
            if shared.effective_fps() != settings.fps {
                info!("Frame rate changed; restarting ScreenCaptureKit capture");
                continue 'stream;
            }
            let now_codec = videotoolbox::negotiated(shared);
            if std::mem::replace(&mut codec, now_codec) != now_codec
                && videotoolbox::picture_for(shared, codec, screen) != pixels
            {
                info!(
                    ?codec,
                    "Another codec takes another size; restarting ScreenCaptureKit capture"
                );
                continue 'stream;
            }
            let chosen = choice.display(Instant::now());
            if chosen != Some(display_id) {
                match chosen {
                    Some(to) => {
                        info!(from = display_id, to, "Moving capture to another display")
                    }
                    None => info!("Nobody is connected; ScreenCaptureKit capture stops"),
                }
                continue 'stream;
            }
            heartbeat(&shared.hb_capture_loop_ms);
            let watching = shared.client_connected();
            if was_watching && !watching {
                pacing.viewer_left();
            }
            was_watching = watching;
            if !watching {
                idle_heartbeat(shared, crate::clock::host_now_us() / 1000);
            }
            let now = Instant::now();
            let wait = pacing
                .keepalive_in(
                    watching,
                    cached.is_some(),
                    KeyPicture::of(shared, crate::clock::host_now_us() / 1000),
                    now,
                )
                .map_or(POLL, |due| due.min(POLL));
            match next_step(stream.deliveries(), wait.is_zero()) {
                Step::Fail(failure) => {
                    warn!(?failure, "ScreenCaptureKit stopped the stream");
                    return Err(error(failure));
                }
                Step::Resend => {
                    if resized(bounds, display_geometry(display_id).0) {
                        continue 'stream;
                    }
                    if let Some(surface) = cached.clone() {
                        publish(surface, now, true, frame_number);
                        pacing.resent(now);
                    }
                    continue;
                }
                Step::Wait => {}
            }
            match stream.deliveries().next(wait) {
                Some(Delivery::Frame(delivered)) => {
                    if let Some(rect) = delivered.screen_rect {
                        if !is_from_display(rect, bounds) {
                            // The user may have moved the display; only a
                            // frame matching its live bounds is shown.
                            let (live, _) = display_geometry(display_id);
                            if !is_from_display(rect, live) {
                                warn!(?rect, ?live, "Dropped a frame from another display");
                                continue;
                            }
                            if resized(bounds, live) {
                                info!(?bounds, ?live, "The display has another size; restarting ScreenCaptureKit capture");
                                continue 'stream;
                            }
                            bounds = live;
                            publish_geometry(publisher, display_id, bounds, pixels);
                        }
                    }
                    if !resumed && delivered.status == FrameStatus::Complete {
                        resumed = true;
                        crate::capture::recovery::note_capture_resumed(publisher);
                    }
                    match pacing.on_frame(delivered.status, watching, delivered.at) {
                        Some(FrameUse::Publish) => {
                            if let Some(surface) = delivered.surface {
                                cached = Some(surface.clone());
                                publish(surface, delivered.at, false, frame_number);
                            }
                        }
                        Some(FrameUse::Cache) => cached = delivered.surface,
                        None => {}
                    }
                }
                Some(Delivery::Stopped(failure)) => {
                    warn!(?failure, "ScreenCaptureKit stopped the stream");
                    return Err(error(failure));
                }
                None => {}
            }
        }
    }
}
