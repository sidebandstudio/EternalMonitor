//! Input relay: turns the client's INPUT_EVENT messages (normalized
//! coordinates over the displayed video) into Windows input injection.
//!
//! [`neutral`] reads each wire event into platform-neutral intents; this
//! module converts them to Windows units ([`resolve`]). Coordinate mapping,
//! stroke state, deduplication and wheel scaling are portable and
//! unit-tested. Native pen and `SendInput` calls live in `windows_inject.rs`;
//! other platforms record events for the end-to-end tests instead. The
//! macOS conversion to CGEvents is [`mac`].

use eternal_wire::v2::control::{Fingers, InputEvent};
mod hid;
#[cfg(target_os = "linux")]
pub(crate) mod linux;
pub use hid::hid_to_scancode;
#[cfg(any(target_os = "macos", test))]
pub mod mac;
pub mod neutral;
use neutral::{Button, InputIntent, NormPoint};

mod injector;
#[cfg(test)]
pub(crate) use injector::{tests::Taps, Sink};
pub use injector::{Injector, InputThread, Touch};

mod touch;
pub use touch::{TouchContact, TouchPhase};

#[cfg(target_os = "linux")]
mod linux_mark;
#[cfg(windows)]
pub mod windows_inject;
#[cfg(windows)]
mod windows_mark;
#[cfg(windows)]
mod windows_touch;

#[cfg(any(windows, test))]
mod pen_contact;
#[cfg(any(windows, test))]
mod pen_device;
mod pen_mark;
#[cfg(target_os = "linux")]
pub(crate) use linux_mark::paint_ring;
mod pen_taps;
#[cfg(any(windows, test))]
mod probe_guard;
#[cfg(any(windows, test))]
pub(crate) mod send_input;

/// Desktop-space rectangle of the captured output (from DXGI's
/// `DesktopCoordinates`) — the target space for absolute pointer mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureGeometry {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

/// The whole Windows virtual screen (all monitors' bounding box); absolute
/// `SendInput` coordinates are normalized 0..65535 over THIS rect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualScreen {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

/// Why input can't be posted right now. Only a Mac says so; Windows has no
/// permission to give, and its secure desktop takes no input by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputBlocked {
    /// Accessibility isn't allowed, or was taken away.
    NoPermission,
    /// The Mac is locked: input must never reach the lock screen.
    ScreenLocked,
}

/// Input kinds on the wire (`InputEvent.kind`).
pub const KIND_TOUCH: u8 = 0;
pub const KIND_PENCIL: u8 = 1;
pub const KIND_MOUSE_ABS: u8 = 2;
pub const KIND_SCROLL: u8 = 3;
pub const KIND_KEY: u8 = 4;
pub const KIND_TEXT: u8 = 5;
pub const KIND_HOVER: u8 = 6;

/// Phases (`InputEvent.phase`).
pub const PHASE_BEGAN: u8 = 0;
pub const PHASE_MOVED: u8 = 1;
pub const PHASE_ENDED: u8 = 2;
pub const PHASE_CANCELLED: u8 = 3;

/// A fully-resolved injection command, ready for the Windows backend (or a test
/// recorder off Windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Injection {
    /// Native pen coordinates are desktop pixels, not SendInput's 0..65535 space.
    Pen(PenSample),
    /// One finger of a touchscreen's frame, in desktop pixels too.
    Touch(TouchContact),
    /// The touchscreen went, and what was down on it is cancelled.
    #[cfg(not(windows))]
    TouchGone,
    KeyDown {
        scan: u16,
        extended: bool,
    },
    KeyUp {
        scan: u16,
        extended: bool,
    },
    Unicode(u16),
    /// Absolute pointer move in virtual-screen normalized space (0..65535).
    MoveAbs {
        x: u16,
        y: u16,
    },
    LeftDown {
        x: u16,
        y: u16,
    },
    LeftUp {
        x: u16,
        y: u16,
    },
    RightDown {
        x: u16,
        y: u16,
    },
    RightUp {
        x: u16,
        y: u16,
    },
    MiddleDown {
        x: u16,
        y: u16,
    },
    MiddleUp {
        x: u16,
        y: u16,
    },
    /// Vertical wheel in WHEEL_DELTA units (positive = away from user).
    Wheel {
        delta: i32,
    },
    /// Horizontal wheel.
    HWheel {
        delta: i32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PenPhase {
    Down,
    Move,
    Up,
    Cancel,
    /// Ends the contact so that it leaves nothing behind: Windows takes
    /// `Cancel` for a lift.
    Forget,
    Hover,
    Leave,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PenSample {
    pub phase: PenPhase,
    pub x: i32,
    pub y: i32,
    /// The wire position `x` and `y` were mapped from, so a sample injected
    /// later can be mapped again onto the capture rect current by then.
    pub x_norm: u16,
    pub y_norm: u16,
    pub pressure: u32,
    pub tilt_x: i32,
    pub tilt_y: i32,
}

/// Map a wire-normalized point (0..65535 over the displayed video, which the
/// client letterbox-corrects before sending) to a desktop pixel on the
/// captured output.
///
/// `output` is the whole capture, also when the video leaves out its odd
/// last column or row ([`crate::encoder::encoded_size`]): the video's `n`
/// pixels then span `n` steps of this mapping, so each one's centre lands
/// on its own desktop pixel, and the picture's far edge on the pixel left
/// out, which stays reachable.
pub fn norm_to_output_pixel(x_norm: u16, y_norm: u16, output: CaptureGeometry) -> (i32, i32) {
    let x = output.left
        + ((u64::from(x_norm) * u64::from(output.width.saturating_sub(1))) / 65_535) as i32;
    let y = output.top
        + ((u64::from(y_norm) * u64::from(output.height.saturating_sub(1))) / 65_535) as i32;
    (x, y)
}

/// Map a desktop pixel to `SendInput`'s absolute virtual-screen space
/// (0..65535 across the whole virtual desktop, MOUSEEVENTF_VIRTUALDESK).
///
/// Assumed landing model: Windows resolves `abs` to
/// `origin + floor(abs * span / 65536)`. That is the documented 0..65535
/// normalisation over the virtual desktop with truncation, the model the
/// probe guard uses, and it matched every pixel `Test-PenMapping.ps1`
/// measured on 5,360 to 8,092 px wide desktops. Pixel `rel` therefore owns
/// the abs interval `[ceil(rel * 65536 / span), ceil((rel + 1) * 65536 / span))`.
/// Aim at the pixel centre, which survives a rounding (rather than
/// truncating) driver too, but clamp it into that interval: on desktops wider
/// than 32,768 px the centre alone can fall below it. Desktops wider than
/// 65,536 px leave some pixels unreachable; those take the nearest one.
pub fn desktop_pixel_to_abs(x: i32, y: i32, screen: VirtualScreen) -> (u16, u16) {
    let clamp_span = |value: i32, origin: i32, span: u32| -> u16 {
        let span = i64::from(span.max(1));
        let rel = (i64::from(value) - i64::from(origin)).clamp(0, span - 1);
        let ceil_div = |n: i64| (n + span - 1) / span;
        let first = ceil_div(rel * 65_536);
        let last = (ceil_div((rel + 1) * 65_536) - 1).max(first);
        let centre = (2 * rel + 1) * 65_536 / (2 * span);
        centre.clamp(first, last).min(65_535) as u16
    };
    (
        clamp_span(x, screen.left, screen.width),
        clamp_span(y, screen.top, screen.height),
    )
}

/// Map a desktop pixel to `InjectSyntheticPointerInput`'s location space.
/// That API measures `ptPixelLocation` from the virtual screen's top-left,
/// not from the primary monitor's origin, so a monitor left of or above the
/// primary would otherwise shift every pen sample by the virtual screen's
/// negative origin, or push it off the desktop entirely.
pub fn desktop_pixel_to_pointer_location(x: i32, y: i32, screen: VirtualScreen) -> (i32, i32) {
    (x.saturating_sub(screen.left), y.saturating_sub(screen.top))
}

/// Where Pencil samples go on this host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PenPath {
    /// Windows Ink synthetic pen device.
    Native,
    /// `SendInput` mouse events, when no pen device could be created.
    Mouse,
    /// The off-Windows test recorder.
    Recorder,
}

/// Everything that decides where an injected pointer lands. Logged once per
/// session and whenever it changes, so field reports show the actual layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputMapping {
    pub output: CaptureGeometry,
    pub screen: VirtualScreen,
    pub dpi_awareness: &'static str,
    pub pen_path: PenPath,
}

/// One pixel of client scroll → wheel delta. Apple reports pixel-ish deltas;
/// Windows wheels tick in 120s. 120/40 ≈ three-pixels-per-tick feels natural.
pub fn scroll_to_wheel(delta_px: i16) -> i32 {
    i32::from(delta_px) * 3
}

/// Number of recent edge ids remembered. The client sends each press/release
/// twice for loss tolerance, and Wi-Fi aggregation reorders freely, so the two
/// copies of one edge routinely arrive with other edges between them. A single
/// remembered id could not survive that: began(N), ended(N+1), began(N) walked
/// the slot N -> N+1 -> N and let the replayed press through, injecting a
/// double click where the user tapped once.
const RECENT_EDGE_IDS: usize = 8;

/// Drops duplicate began/ended events while letting distinct events through.
#[derive(Debug, Default)]
pub struct EventDeduper {
    recent: [Option<u32>; RECENT_EDGE_IDS],
    next: usize,
}

impl EventDeduper {
    /// True if the event should be processed.
    pub fn accept(&mut self, event: &InputEvent) -> bool {
        match event.phase {
            PHASE_BEGAN | PHASE_ENDED | PHASE_CANCELLED => {
                if self.recent.contains(&Some(event.event_id)) {
                    return false;
                }
                self.recent[self.next] = Some(event.event_id);
                self.next = (self.next + 1) % RECENT_EDGE_IDS;
                true
            }
            // Moves are idempotent-ish; duplicates are harmless.
            _ => true,
        }
    }
}

/// Each held control has its own sequence. A release can overtake both
/// copies of its press, or be retried after an unrelated burst of input.
/// Comparing every control to one global counter would lose real releases.
#[derive(Debug, Default)]
struct InputOrder {
    recent: EventDeduper,
    keys: std::collections::BTreeMap<u16, u32>,
    buttons: [Option<u32>; 3],
    pen: Option<u32>,
}

impl InputOrder {
    fn accept(&mut self, event: &InputEvent) -> bool {
        let id = event.event_id;
        let newer = |last: u32| id.wrapping_sub(last) as i32 > 0;
        if event.phase > PHASE_CANCELLED
            || !(event.input_ver == 1 || (event.kind == KIND_PENCIL && event.input_ver == 2))
        {
            return false;
        }
        if !self.recent.accept(event) {
            return false;
        }
        match event.kind {
            KIND_KEY if event.phase != PHASE_MOVED => {
                if self
                    .keys
                    .get(&event.keycode)
                    .is_some_and(|&last| !newer(last))
                {
                    return false;
                }
                self.keys.insert(event.keycode, id);
            }
            KIND_TOUCH | KIND_MOUSE_ABS => {
                let button = if event.buttons & 4 != 0 {
                    2
                } else {
                    usize::from(event.buttons & 2 != 0)
                };
                if !self.buttons[button].is_none_or(newer) {
                    return false;
                }
                // A middle drag takes over from the pen. Neither a late pen
                // sample nor the previous drag may reverse that handoff.
                if button == 2 && !self.pen.is_none_or(newer) {
                    return false;
                }
                // A move can precede the press that starts it.
                if event.phase != PHASE_MOVED {
                    self.buttons[button] = Some(id);
                    if button == 2 {
                        self.pen = Some(id);
                    }
                }
            }
            KIND_PENCIL => {
                if !self.pen.is_none_or(newer) {
                    return false;
                }
                self.pen = Some(id);
            }
            _ => {}
        }
        true
    }
}

/// Resolve one wire event into zero or more Windows injections: the neutral
/// intents (`neutral::resolve_intents`) converted to `SendInput`'s absolute
/// space, scan codes and wheel units, and the pen's desktop pixels.
pub fn resolve(
    event: &InputEvent,
    output: CaptureGeometry,
    screen: VirtualScreen,
) -> Vec<Injection> {
    neutral::resolve_intents(event)
        .into_iter()
        .flat_map(|intent| windows_injections(intent, output, screen))
        .collect()
}

/// One neutral intent in Windows units.
fn windows_injections(
    intent: InputIntent,
    output: CaptureGeometry,
    screen: VirtualScreen,
) -> Vec<Injection> {
    let abs = |at: NormPoint| {
        let (px, py) = norm_to_output_pixel(at.x, at.y, output);
        desktop_pixel_to_abs(px, py, screen)
    };
    match intent {
        InputIntent::Pen(pen) => {
            let (x, y) = norm_to_output_pixel(pen.at.x, pen.at.y, output);
            vec![Injection::Pen(PenSample {
                phase: pen.phase,
                x,
                y,
                x_norm: pen.at.x,
                y_norm: pen.at.y,
                pressure: (u32::from(pen.pressure_x1000) * 1024 + 500) / 1000,
                tilt_x: i32::from(pen.tilt_x),
                tilt_y: i32::from(pen.tilt_y),
            })]
        }
        InputIntent::PointerMove { at } => {
            let (x, y) = abs(at);
            vec![Injection::MoveAbs { x, y }]
        }
        InputIntent::ButtonDown { button, at } => {
            let (x, y) = abs(at);
            vec![match button {
                Button::Left => Injection::LeftDown { x, y },
                Button::Right => Injection::RightDown { x, y },
                Button::Middle => Injection::MiddleDown { x, y },
            }]
        }
        InputIntent::ButtonUp { button, at } => {
            let (x, y) = abs(at);
            vec![match button {
                Button::Left => Injection::LeftUp { x, y },
                Button::Right => Injection::RightUp { x, y },
                Button::Middle => Injection::MiddleUp { x, y },
            }]
        }
        InputIntent::Key { usage, down, .. } => {
            let Some((scan, extended)) = hid_to_scancode(usage) else {
                return Vec::new();
            };
            vec![if down {
                Injection::KeyDown { scan, extended }
            } else {
                Injection::KeyUp { scan, extended }
            }]
        }
        InputIntent::Text(unit) => vec![Injection::Unicode(unit)],
        InputIntent::Scroll { at, dx, dy } => {
            let (x, y) = abs(at);
            let mut injections = vec![Injection::MoveAbs { x, y }];
            if dy != 0 {
                injections.push(Injection::Wheel {
                    delta: scroll_to_wheel(dy),
                });
            }
            if dx != 0 {
                injections.push(Injection::HWheel {
                    delta: scroll_to_wheel(dx),
                });
            }
            injections
        }
    }
}

/// Off-Windows sink: records what WOULD be injected so the end-to-end tests
/// can assert the full wire→mapping path. Windows injects for real.
#[cfg(not(windows))]
pub mod recorder {
    use super::Injection;

    /// The end-to-end tests record on the input thread and read on their
    /// own. Unit tests run in parallel, so each keeps its own record, which
    /// the input threads it starts write to.
    fn recorded<R>(f: impl FnOnce(&mut Vec<Injection>) -> R) -> R {
        #[cfg(not(test))]
        {
            static RECORDED: std::sync::Mutex<Vec<Injection>> = std::sync::Mutex::new(Vec::new());
            f(&mut RECORDED.lock().unwrap())
        }
        #[cfg(test)]
        {
            current().with(f)
        }
    }

    /// A unit test's own record, which the threads it starts share.
    #[cfg(test)]
    #[derive(Debug, Clone, Default)]
    pub struct Record(std::sync::Arc<std::sync::Mutex<Vec<Injection>>>);

    #[cfg(test)]
    impl Record {
        fn with<R>(&self, f: impl FnOnce(&mut Vec<Injection>) -> R) -> R {
            f(&mut self.0.lock().unwrap())
        }
    }

    #[cfg(test)]
    thread_local! {
        static RECORD: std::cell::RefCell<Record> = std::cell::RefCell::default();
    }

    /// This thread's record, for a thread it starts to [`adopt`].
    #[cfg(test)]
    pub fn current() -> Record {
        RECORD.with_borrow(Record::clone)
    }

    /// Record on this thread into `record`.
    #[cfg(test)]
    pub fn adopt(record: Record) {
        RECORD.set(record);
    }

    pub fn record(injections: &[Injection]) {
        recorded(|recorded| recorded.extend_from_slice(injections));
    }

    pub fn take() -> Vec<Injection> {
        recorded(std::mem::take)
    }

    pub fn peek() -> Vec<Injection> {
        recorded(|recorded| recorded.clone())
    }
}

/// Off Windows, a test can give every relay on its thread a native pen
/// device that accepts every frame on the real clock, so the transport loop
/// spaces and flushes pen frames as it does on Windows.
#[cfg(all(test, not(windows)))]
pub(crate) mod native_pen {
    use super::pen_contact::{Outcome, PointerKind};
    use super::pen_device::{PenApi, PenDevice};
    use super::{CaptureGeometry, Injection, PenSample, VirtualScreen};
    use parking_lot::Mutex;
    use std::cell::RefCell;
    use std::sync::Arc;
    use std::time::Instant;

    pub(crate) const SCREEN: VirtualScreen = VirtualScreen {
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
    };

    /// Frames Windows took, with when.
    pub(crate) type Taken = Arc<Mutex<Vec<(PenSample, Instant)>>>;

    #[derive(Debug)]
    pub(crate) struct Windows(Taken);

    impl PenApi for Windows {
        type Handle = ();
        type Error = &'static str;
        fn create(&mut self) -> Result<(), &'static str> {
            Ok(())
        }
        fn destroy(&mut self, _: ()) {}
        fn screen(&self) -> VirtualScreen {
            SCREEN
        }
        fn now(&self) -> Instant {
            Instant::now()
        }
        fn inject(
            &mut self,
            _: (),
            frame: PenSample,
            _: PointerKind,
            _: VirtualScreen,
            _: Option<CaptureGeometry>,
        ) -> Outcome {
            self.0.lock().push((frame, Instant::now()));
            Outcome::Injected
        }
        fn send_mouse(&mut self, inputs: &[Injection]) -> usize {
            inputs.len()
        }
        fn owe_release(&mut self, _: (i32, i32)) {}
        fn take_owed_release(&mut self) -> Option<(i32, i32)> {
            None
        }
    }

    thread_local! {
        static DEVICE: RefCell<Option<PenDevice<Windows>>> = const { RefCell::new(None) };
    }

    /// Give this thread's relays a device, and return what Windows takes.
    pub(crate) fn install() -> Taken {
        let taken = Taken::default();
        DEVICE.set(Some(PenDevice::new(Windows(Arc::clone(&taken)))));
        taken
    }

    /// The installed device, if any.
    pub(crate) fn with<R>(f: impl FnOnce(&mut PenDevice<Windows>) -> R) -> Option<R> {
        DEVICE.with_borrow_mut(|device| device.as_mut().map(f))
    }
}

/// Lets an end-to-end test hold every injection where Windows' calls would
/// be, as Windows held them while it reconfigured displays.
#[cfg(feature = "test-hooks")]
pub mod hold {
    use parking_lot::{Condvar, Mutex};

    #[derive(Default)]
    struct Held {
        on: bool,
        /// Only the first injection waits; later ones pass, as on a thread
        /// Windows is not holding.
        first_only: bool,
        waiting: usize,
    }

    static HELD: Mutex<Held> = Mutex::new(Held {
        on: false,
        first_only: false,
        waiting: 0,
    });
    static RELEASED: Condvar = Condvar::new();

    /// Every injection waits until [`release`].
    pub fn hold() {
        *HELD.lock() = Held {
            on: true,
            ..Held::default()
        };
    }

    /// The next injection waits until [`release`]; the rest pass.
    pub fn hold_next() {
        *HELD.lock() = Held {
            on: true,
            first_only: true,
            waiting: 0,
        };
    }

    pub fn release() {
        HELD.lock().on = false;
        RELEASED.notify_all();
    }

    /// Injections waiting now.
    pub fn waiting() -> usize {
        HELD.lock().waiting
    }

    pub(super) fn pass() {
        let mut held = HELD.lock();
        if !held.on || (held.first_only && held.waiting > 0) {
            return;
        }
        held.waiting += 1;
        while held.on {
            RELEASED.wait(&mut held);
        }
        held.waiting -= 1;
    }
}

fn log_injections(injections: &[Injection]) {
    if std::env::var("ETERNAL_INPUT_RECORDER_LOG").is_ok_and(|value| value == "1") {
        for injection in injections {
            tracing::info!(command = ?injection, "Input injection");
        }
    }
}

/// The transport's per-connection relay state: an edge deduper scoped to the
/// current session (a superseded session restarts its `event_id` counter, so
/// dedupe state must not leak across sessions).
#[derive(Debug, Default)]
pub struct InputRelay {
    session: Option<(u32, InputOrder)>,
    held: HeldInputs,
    dropped: DroppedPresses,
    /// Whether a tap of the Pencil stays where it began: nobody draws.
    clean_taps: bool,
    pen_taps: pen_taps::PenTaps,
    last_pen_input: Option<std::time::Instant>,
    /// The capture rect the last batch was mapped onto.
    output: Option<CaptureGeometry>,
    logged_mapping: Option<InputMapping>,
    mark: pen_mark::PenMark,
    #[cfg(windows)]
    pen_device: windows_inject::PenDevice,
    #[cfg(windows)]
    releases: send_input::Releases,
    #[cfg(windows)]
    touch: touch::TouchDevice<windows_touch::Win32Touch>,
    #[cfg(not(windows))]
    touch: touch::TouchDevice<RecordedTouch>,
}

/// Off Windows, a touchscreen that takes every frame and records it.
#[cfg(not(windows))]
#[derive(Debug, Default)]
struct RecordedTouch;

#[cfg(not(windows))]
impl touch::TouchApi for RecordedTouch {
    type Handle = ();
    type Error = std::convert::Infallible;
    fn create(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
    fn destroy(&mut self, (): ()) {
        recorder::record(&[Injection::TouchGone]);
    }
    fn inject(&mut self, (): (), frame: &[TouchContact]) -> touch::Taken {
        let frame: Vec<_> = frame.iter().copied().map(Injection::Touch).collect();
        recorder::record(&frame);
        log_injections(&frame);
        touch::Taken::Yes
    }
}

#[derive(Debug, Default)]
struct HeldInputs {
    keys: std::collections::BTreeSet<(u16, bool)>,
    buttons: u8,
    pointer: (u16, u16),
    pen: Option<PenSample>,
}

/// Presses dropped because they arrived late, whose releases are dropped
/// too: the PC never saw them go down.
#[derive(Debug, Default)]
struct DroppedPresses {
    keys: std::collections::BTreeSet<(u16, bool)>,
    buttons: u8,
    /// A Pencil stroke whose start was dropped, to its end.
    pen: bool,
}

/// The [`HeldInputs`] bit of a mouse button injection, and whether it is
/// the press.
fn button_edge(injection: &Injection) -> Option<(u8, bool)> {
    Some(match injection {
        Injection::LeftDown { .. } => (1, true),
        Injection::LeftUp { .. } => (1, false),
        Injection::RightDown { .. } => (2, true),
        Injection::RightUp { .. } => (2, false),
        Injection::MiddleDown { .. } => (4, true),
        Injection::MiddleUp { .. } => (4, false),
        _ => return None,
    })
}

impl HeldInputs {
    /// Keeps of `injections` what may land: all of fresh input but the
    /// release of a press dropped before, and of late input only what
    /// releases a key, button or Pencil contact the PC holds, where it was
    /// last seen. Nothing is left held that the iPad has released.
    fn drop_late(&self, dropped: &mut DroppedPresses, injections: &mut Vec<Injection>, late: bool) {
        let pen_contact = self
            .pen
            .is_some_and(|pen| matches!(pen.phase, PenPhase::Down | PenPhase::Move));
        injections.retain_mut(|injection| {
            if let Some((bit, press)) = button_edge(injection) {
                let held = self.buttons & bit != 0;
                if press {
                    if late && !held {
                        dropped.buttons |= bit;
                    } else if !late {
                        dropped.buttons &= !bit;
                    }
                    return !late;
                }
                let pressed_late = dropped.buttons & bit != 0;
                dropped.buttons &= !bit;
                if held && late {
                    let (x, y) = self.pointer;
                    match injection {
                        Injection::LeftUp { x: at_x, y: at_y }
                        | Injection::RightUp { x: at_x, y: at_y }
                        | Injection::MiddleUp { x: at_x, y: at_y } => (*at_x, *at_y) = (x, y),
                        _ => {}
                    }
                }
                return held || (!late && !pressed_late);
            }
            match injection {
                Injection::KeyDown { scan, extended } => {
                    let key = (*scan, *extended);
                    if !late {
                        dropped.keys.remove(&key);
                    } else if !self.keys.contains(&key) {
                        dropped.keys.insert(key);
                    }
                    !late
                }
                Injection::KeyUp { scan, extended } => {
                    let key = (*scan, *extended);
                    let pressed_late = dropped.keys.remove(&key);
                    self.keys.contains(&key) || (!late && !pressed_late)
                }
                Injection::Pen(sample) => match sample.phase {
                    PenPhase::Down => {
                        if !late {
                            dropped.pen = false;
                        } else if !pen_contact {
                            dropped.pen = true;
                        }
                        !late
                    }
                    PenPhase::Move => !late && !(dropped.pen && !pen_contact),
                    PenPhase::Hover => {
                        if !late {
                            dropped.pen = false;
                        }
                        !late
                    }
                    PenPhase::Up | PenPhase::Cancel | PenPhase::Forget | PenPhase::Leave => {
                        let stroke_dropped = std::mem::take(&mut dropped.pen);
                        match self.pen {
                            Some(held) if late => {
                                (sample.x, sample.y) = (held.x, held.y);
                                (sample.x_norm, sample.y_norm) = (held.x_norm, held.y_norm);
                                true
                            }
                            Some(_) => true,
                            None => !late && !stroke_dropped,
                        }
                    }
                },
                _ => !late,
            }
        });
    }

    fn record(&mut self, injections: &[Injection]) {
        for injection in injections {
            match *injection {
                Injection::Pen(sample) => {
                    self.pen = if matches!(
                        sample.phase,
                        PenPhase::Up | PenPhase::Leave | PenPhase::Cancel | PenPhase::Forget
                    ) {
                        None
                    } else {
                        Some(sample)
                    };
                }
                Injection::KeyDown { scan, extended } => {
                    self.keys.insert((scan, extended));
                }
                Injection::KeyUp { scan, extended } => {
                    self.keys.remove(&(scan, extended));
                }
                Injection::MoveAbs { x, y } => self.pointer = (x, y),
                Injection::LeftDown { .. } => self.buttons |= 1,
                Injection::LeftUp { .. } => self.buttons &= !1,
                Injection::RightDown { .. } => self.buttons |= 2,
                Injection::RightUp { .. } => self.buttons &= !2,
                Injection::MiddleDown { .. } => self.buttons |= 4,
                Injection::MiddleUp { .. } => self.buttons &= !4,
                _ => {}
            }
        }
    }

    fn release(&mut self) -> Vec<Injection> {
        let mut releases: Vec<_> = std::mem::take(&mut self.keys)
            .into_iter()
            .map(|(scan, extended)| Injection::KeyUp { scan, extended })
            .collect();
        let (x, y) = self.pointer;
        if self.buttons & 1 != 0 {
            releases.push(Injection::LeftUp { x, y });
        }
        if self.buttons & 2 != 0 {
            releases.push(Injection::RightUp { x, y });
        }
        if self.buttons & 4 != 0 {
            releases.push(Injection::MiddleUp { x, y });
        }
        self.buttons = 0;
        if let Some(mut sample) = self.pen.take() {
            sample.phase = if matches!(sample.phase, PenPhase::Down | PenPhase::Move) {
                PenPhase::Cancel
            } else {
                PenPhase::Leave
            };
            sample.pressure = 0;
            releases.push(Injection::Pen(sample));
        }
        releases
    }
}

impl InputRelay {
    pub fn pen_available(&self) -> bool {
        #[cfg(windows)]
        {
            self.pen_device.available()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    /// Whether Windows gave no touch device when a finger needed one.
    pub fn touch_refused(&self) -> bool {
        self.touch.refused()
    }

    /// The fingers on the picture, for a touchscreen's; see
    /// [`touch::TouchDevice::fingers`].
    pub fn fingers(
        &mut self,
        session_id: u32,
        fingers: &Fingers,
        output: CaptureGeometry,
        late: bool,
    ) {
        if !self
            .session
            .as_ref()
            .is_some_and(|(id, _)| *id == session_id)
        {
            self.reset();
            self.session = Some((session_id, InputOrder::default()));
        }
        self.log_mapping(session_id, output, current_virtual_screen(output));
        self.touch
            .fingers(session_id, fingers, output, late, std::time::Instant::now());
    }

    /// Names resting fingers to Windows again, and ends them if the iPad
    /// went silent.
    pub fn keep_fingers_alive(&mut self, output: Option<CaptureGeometry>) {
        self.touch.tick(output, std::time::Instant::now());
    }

    pub fn fingers_tick_needed(&self) -> bool {
        self.touch.tick_needed()
    }

    /// Whether the transport's refresh tick has pen work: a native device to
    /// keep alive, mouse fallback input Windows refused, or moves that wait
    /// for the end of a tap.
    pub fn pen_tick_needed(&self) -> bool {
        if self.pen_taps.wait() {
            return true;
        }
        #[cfg(windows)]
        {
            self.releases.waiting()
                || self.pen_device.available()
                || self.pen_device.mouse_waiting()
        }
        #[cfg(all(test, not(windows)))]
        {
            native_pen::with(|device| device.available() || device.mouse_waiting()).unwrap_or(false)
        }
        #[cfg(all(not(test), not(windows)))]
        {
            false
        }
    }

    /// When the transport should call `keep_pen_alive` for a pen frame held
    /// back to keep frames `FRAME_SPACING` apart, which a backlog of samples
    /// needs. Waiting for it never blocks the transport.
    pub fn pen_spaced_until(&self) -> Option<std::time::Instant> {
        #[cfg(windows)]
        {
            self.pen_device.spaced_until()
        }
        #[cfg(all(test, not(windows)))]
        {
            native_pen::with(|device| device.spaced_until()).flatten()
        }
        #[cfg(all(not(test), not(windows)))]
        {
            None
        }
    }

    pub fn pen_path(&self) -> PenPath {
        if cfg!(windows) {
            if self.pen_available() {
                PenPath::Native
            } else {
                PenPath::Mouse
            }
        } else {
            PenPath::Recorder
        }
    }

    #[cfg(windows)]
    fn retry_releases(&mut self) {
        self.releases.retry(|batch| {
            let sent = windows_inject::inject(batch, &mut self.pen_device, self.output);
            self.held.record(&batch[..sent]);
            sent
        });
    }

    /// How many of `injections` landed, from the first on.
    fn inject(&mut self, injections: &[Injection]) -> usize {
        #[cfg(feature = "test-hooks")]
        hold::pass();
        #[cfg(windows)]
        let injections = {
            self.retry_releases();
            let sent = windows_inject::inject(injections, &mut self.pen_device, self.output);
            self.releases.note(injections, sent);
            &injections[..sent]
        };
        self.held.record(injections);
        #[cfg(not(windows))]
        {
            recorder::record(injections);
            log_injections(injections);
        }
        // Once Windows has the sample: the ring never comes before the pen.
        for injection in injections {
            if let Injection::Pen(sample) = injection {
                self.mark.follow(*sample);
            }
        }
        injections.len()
    }

    /// Whether the PC shows a ring where the Pencil is, from here on.
    pub fn mark_pen(&mut self, on: bool) {
        self.mark.turn(on);
    }

    /// Release keys/buttons when a session ends, expires, or is superseded.
    pub fn reset(&mut self) {
        if !self.forget_tap() {
            if let Some(output) = self.output {
                for event in self.pen_taps.let_go() {
                    self.land(&event, output, false);
                }
            }
        }
        #[cfg(windows)]
        self.retry_releases();
        let releases = self.held.release();
        // The pen device ends only the pointer Windows holds, natively or on
        // the mouse fallback, and drops samples Windows never received,
        // which a release would queue behind.
        #[cfg(windows)]
        let releases: Vec<_> = {
            self.pen_device.reset(std::time::Instant::now());
            releases
                .into_iter()
                .filter(|injection| !matches!(injection, Injection::Pen(_)))
                .collect()
        };
        self.inject(&releases);
        self.mark.leave();
        self.touch.reset();
        self.dropped = DroppedPresses::default();
        self.session = None;
        self.last_pen_input = None;
        self.logged_mapping = None;
    }

    fn log_mapping(&mut self, session_id: u32, output: CaptureGeometry, screen: VirtualScreen) {
        #[cfg(windows)]
        let dpi_awareness = windows_inject::dpi_awareness();
        #[cfg(not(windows))]
        let dpi_awareness = "not_windows";
        let mapping = InputMapping {
            output,
            screen,
            dpi_awareness,
            pen_path: self.pen_path(),
        };
        if self.logged_mapping == Some(mapping) {
            return;
        }
        self.logged_mapping = Some(mapping);
        let (offset_x, offset_y) =
            desktop_pixel_to_pointer_location(output.left, output.top, screen);
        tracing::info!(
            session_id,
            output_left = output.left,
            output_top = output.top,
            output_width = output.width,
            output_height = output.height,
            virtual_left = screen.left,
            virtual_top = screen.top,
            virtual_width = screen.width,
            virtual_height = screen.height,
            pen_origin_x = offset_x,
            pen_origin_y = offset_y,
            dpi_awareness,
            pen_path = ?mapping.pen_path,
            "Input mapping geometry"
        );
    }

    /// Windows expires stationary synthetic contacts unless they are refreshed.
    /// Real samples always win; never keep a released or disconnected tip down.
    /// `output` is the current capture rect: a held contact follows it if the
    /// display moved or changed mode since the Pencil last moved. Also sends
    /// frames held back for their spacing.
    pub fn keep_pen_alive(&mut self, output: Option<CaptureGeometry>) {
        #[cfg(windows)]
        self.retry_releases();
        #[cfg(windows)]
        self.pen_device
            .flush(output.or(self.output), std::time::Instant::now());
        #[cfg(all(test, not(windows)))]
        native_pen::with(|device| device.flush(output.or(self.output), std::time::Instant::now()));
        let Some(output) = output else {
            return;
        };
        for event in self.pen_taps.due(std::time::Instant::now()) {
            self.land(&event, output, false);
        }
        if let Some(refresh) = self.pen_refresh(std::time::Instant::now(), output) {
            let screen = current_virtual_screen(output);
            if let Some((session_id, _)) = self.session {
                self.log_mapping(session_id, output, screen);
            }
            self.output = Some(output);
            self.inject(&[refresh]);
        }
    }

    fn pen_refresh(
        &mut self,
        now: std::time::Instant,
        output: CaptureGeometry,
    ) -> Option<Injection> {
        let last = self.last_pen_input?;
        if now.saturating_duration_since(last) < std::time::Duration::from_millis(50) {
            return None;
        }
        let mut sample = self.held.pen?;
        sample.phase = match sample.phase {
            PenPhase::Down | PenPhase::Move => PenPhase::Move,
            PenPhase::Hover => PenPhase::Hover,
            _ => return None,
        };
        // Follow the display if it moved or changed mode under a still Pencil.
        (sample.x, sample.y) = norm_to_output_pixel(sample.x_norm, sample.y_norm, output);
        self.held.record(&[Injection::Pen(sample)]);
        self.last_pen_input = Some(now);
        Some(Injection::Pen(sample))
    }

    /// Dedupe, map, and inject one session-validated event.
    pub fn relay(&mut self, session_id: u32, event: &InputEvent, output: CaptureGeometry) {
        self.relay_event(session_id, event, output, false);
    }

    /// [`Self::relay`] for an event that arrived late (see
    /// `transport::session::INPUT_LATE`): only a release of what the PC holds
    /// lands.
    pub fn relay_late(&mut self, session_id: u32, event: &InputEvent, output: CaptureGeometry) {
        self.relay_event(session_id, event, output, true);
    }

    fn relay_event(
        &mut self,
        session_id: u32,
        event: &InputEvent,
        output: CaptureGeometry,
        late: bool,
    ) {
        match &self.session {
            Some((id, _)) if *id == session_id => {}
            _ => {
                self.reset();
                self.session = Some((session_id, InputOrder::default()));
            }
        }
        #[cfg(windows)]
        if self.releases.waiting() {
            // Even a duplicate release is a chance to finish a short write.
            self.retry_releases();
        }
        let (_, order) = self.session.as_mut().expect("just ensured");
        if !order.accept(event) {
            return;
        }
        // The pen and middle button share a tip. Even if only a release
        // arrived, or the new press is too late to land, end the previous
        // contact before rejecting any older packets from that contact.
        if event.kind != KIND_PENCIL {
            if matches!(event.kind, KIND_MOUSE_ABS | KIND_TOUCH)
                && event.buttons & 4 != 0
                && event.phase != PHASE_MOVED
            {
                self.leave_pen();
            }
            return self.land(event, output, late);
        }
        if self.held.buttons & 4 != 0 {
            let (x, y) = self.held.pointer;
            self.inject(&[Injection::MiddleUp { x, y }]);
        }
        if event.phase == PHASE_CANCELLED && event.buttons & 1 != 0 && self.forget_tap() {
            return;
        }
        let moves = if self.clean_taps && !late {
            self.pen_taps
                .take(*event, output, std::time::Instant::now())
        } else {
            let mut moves = self.pen_taps.let_go();
            moves.push(*event);
            moves
        };
        for moved in moves {
            self.land(&moved, output, late && moved.event_id == event.event_id);
        }
    }

    /// The right mouse button, pressed and let go at `at` in `output`.
    /// Whether it went down: a release Windows refuses is sent again later.
    fn right_click(&mut self, session_id: u32, at: NormPoint, output: CaptureGeometry) -> bool {
        // The Pencil hovers no more once its menu is open. If word of that was
        // lost, it leaves now: Windows takes a pen before a mouse.
        if let Some(pen) = self.held.pen {
            self.leave_pen();
            // The menu command and the samples travel separately. An older
            // move can still be newer than our last sample. It must not be
            // treated as a missing down and draw on the menu.
            self.dropped.pen = matches!(pen.phase, PenPhase::Down | PenPhase::Move);
        }
        // A finger can be dragging with the same button. The menu's
        // release would end its drag, even if the press changed nothing.
        if self.held.buttons & 2 != 0 {
            return false;
        }
        let screen = current_virtual_screen(output);
        self.log_mapping(session_id, output, screen);
        self.output = Some(output);
        let injections: Vec<_> = neutral::right_click(at)
            .into_iter()
            .flat_map(|intent| windows_injections(intent, output, screen))
            .collect();
        let landed = self.inject(&injections);
        injections[..landed]
            .iter()
            .any(|injection| matches!(injection, Injection::RightDown { .. }))
    }

    /// The Pencil's contact ends without a lift. If the tip is still where it
    /// came down, and nobody draws, it leaves nothing behind: no click, and no
    /// menu for a tip that rested. Otherwise false, and it ends where it is.
    fn forget_tap(&mut self) -> bool {
        if !self.clean_taps || !self.pen_taps.forget() {
            return false;
        }
        if let Some(mut sample) = self
            .held
            .pen
            .filter(|pen| matches!(pen.phase, PenPhase::Down | PenPhase::Move))
        {
            (sample.phase, sample.pressure) = (PenPhase::Forget, 0);
            let injections = [Injection::Pen(sample)];
            self.inject(&injections);
        }
        true
    }

    /// An entire pair of pen-up packets can be lost. Discard held-back
    /// samples too, or the next refresh could draw while the mouse pans.
    fn leave_pen(&mut self) {
        self.pen_taps = Default::default();
        self.dropped.pen = false;
        self.last_pen_input = None;
        self.mark.leave();
        #[cfg(windows)]
        {
            self.held.pen = None;
            self.pen_device.reset(std::time::Instant::now());
        }
        #[cfg(not(windows))]
        if let Some(mut sample) = self.held.pen.take() {
            sample.phase = match sample.phase {
                PenPhase::Down | PenPhase::Move => PenPhase::Cancel,
                _ => PenPhase::Leave,
            };
            sample.pressure = 0;
            self.inject(&[Injection::Pen(sample)]);
        }
    }

    /// Map and inject one event.
    fn land(&mut self, event: &InputEvent, output: CaptureGeometry, late: bool) {
        let screen = current_virtual_screen(output);
        if let Some((session_id, _)) = self.session {
            self.log_mapping(session_id, output, screen);
        }
        self.output = Some(output);
        let mut injections = resolve(event, output, screen);
        let resolved = injections.len();
        self.held
            .drop_late(&mut self.dropped, &mut injections, late);
        if resolved > 0 && injections.is_empty() {
            return;
        }
        if let Some(Injection::Pen(sample)) = injections.first().copied() {
            let held = self
                .held
                .pen
                .filter(|p| matches!(p.phase, PenPhase::Down | PenPhase::Move));
            match (sample.phase, held) {
                (PenPhase::Down, Some(mut previous)) => {
                    previous.phase = PenPhase::Cancel;
                    previous.pressure = 0;
                    injections.insert(0, Injection::Pen(previous));
                }
                // A lost UDP down can recover at the first actual sample.
                (PenPhase::Move, None) => {
                    injections[0] = Injection::Pen(PenSample {
                        phase: PenPhase::Down,
                        ..sample
                    })
                }
                (PenPhase::Up | PenPhase::Cancel, None) => return,
                (PenPhase::Up, Some(previous))
                    if (sample.x, sample.y) != (previous.x, previous.y) =>
                {
                    // Windows requires up at the last contact position. Carry
                    // a final position update first when the tip lifted
                    // between UIKit's last moved and ended callbacks.
                    injections.insert(
                        0,
                        Injection::Pen(PenSample {
                            phase: PenPhase::Move,
                            pressure: previous.pressure,
                            ..sample
                        }),
                    );
                }
                (PenPhase::Cancel, Some(previous)) => {
                    injections[0] = Injection::Pen(PenSample {
                        phase: PenPhase::Cancel,
                        pressure: 0,
                        ..previous
                    });
                }
                (PenPhase::Hover | PenPhase::Leave, Some(mut previous)) => {
                    previous.phase = PenPhase::Cancel;
                    previous.pressure = 0;
                    injections.insert(0, Injection::Pen(previous));
                }
                _ => {}
            }
        }
        if event.kind == KIND_PENCIL {
            self.last_pen_input = Some(std::time::Instant::now());
        }
        self.inject(&injections);
    }
}

impl Drop for InputRelay {
    fn drop(&mut self) {
        self.reset();
    }
}

/// The absolute space injections land in. Windows asks the OS for the live
/// multi-monitor bounding box; other platforms (the test recorder) treat the
/// captured output as the whole screen.
fn current_virtual_screen(output: CaptureGeometry) -> VirtualScreen {
    #[cfg(windows)]
    {
        let _ = output;
        windows_inject::virtual_screen()
    }
    #[cfg(not(windows))]
    VirtualScreen {
        left: output.left,
        top: output.top,
        width: output.width,
        height: output.height,
    }
}

/// Every monitor Windows has now, by handle and position. Quick enough to ask
/// for each input event, unlike listing displays through the graphics
/// driver, and different as soon as one is unplugged, added or moved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Monitors(pub(crate) Vec<(isize, [i32; 4])>);

pub(crate) fn monitors() -> Monitors {
    #[cfg(test)]
    {
        let fake = TEST_MONITORS.with_borrow(Clone::clone);
        if TEST_MONITORS_SET.get() || !fake.0.is_empty() {
            TEST_MONITORS_SET.set(true);
            return fake;
        }
    }
    #[cfg(windows)]
    {
        windows_inject::monitors()
    }
    #[cfg(not(windows))]
    Monitors::default()
}

#[cfg(test)]
thread_local! {
    /// What [`monitors`] says on this thread, once a test has set any.
    pub(crate) static TEST_MONITORS: std::cell::RefCell<Monitors> = const {
        std::cell::RefCell::new(Monitors(Vec::new()))
    };
    static TEST_MONITORS_SET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: u8, phase: u8, x: u16, y: u16) -> InputEvent {
        InputEvent {
            input_ver: 1,
            kind,
            phase,
            buttons: 1,
            event_id: 1,
            x_norm: x,
            y_norm: y,
            pressure_x1000: 0,
            scroll_dx: 0,
            scroll_dy: 0,
            keycode: 0,
            modifiers: 0,
            client_time_us: 0,
            tilt_x: 0,
            tilt_y: 0,
        }
    }

    /// Asked for each tablet event: the same until something changes, and
    /// every monitor lies on the desktop injections are measured over.
    #[cfg(windows)]
    #[test]
    fn the_monitor_list_is_steady_and_quick() {
        let first = monitors();
        let screen = windows_inject::virtual_screen();
        for (_, [left, top, right, bottom]) in &first.0 {
            assert!(left < right && top < bottom, "{first:?}");
            assert!(*left >= screen.left && *top >= screen.top, "{first:?}");
        }
        let started = std::time::Instant::now();
        for _ in 0..200 {
            assert_eq!(monitors(), first);
        }
        let each = started.elapsed() / 200;
        println!("{} monitors, {each:?} each", first.0.len());
        assert!(each < std::time::Duration::from_millis(1), "{each:?}");
    }

    const OUTPUT: CaptureGeometry = CaptureGeometry {
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
    };
    const SINGLE_SCREEN: VirtualScreen = VirtualScreen {
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
    };

    #[test]
    fn corners_and_center_map_correctly() {
        assert_eq!(norm_to_output_pixel(0, 0, OUTPUT), (0, 0));
        assert_eq!(norm_to_output_pixel(65_535, 65_535, OUTPUT), (1919, 1079));
        let (cx, cy) = norm_to_output_pixel(32_768, 32_768, OUTPUT);
        assert!((cx - 960).abs() <= 1, "center x {cx}");
        assert!((cy - 540).abs() <= 1, "center y {cy}");
    }

    /// A 1365x945 screen streams 1364x944. A touch on the centre of any
    /// pixel of that picture, normalized as the iPad does, lands on that
    /// pixel, and the picture's far edge on the column and row left out.
    #[test]
    fn a_cropped_picture_maps_each_pixel_onto_itself() {
        let output = CaptureGeometry {
            left: -1365,
            top: 0,
            width: 1365,
            height: 945,
        };
        let (width, height) = crate::encoder::encoded_size(output.width, output.height);
        assert_eq!((width, height), (1364, 944));
        // TouchRelay.swift: the touch's fraction of the picture, rounded.
        let norm = |pixel: u32, pixels: u32| {
            ((f64::from(pixel) + 0.5) / f64::from(pixels) * 65_535.0).round() as u16
        };
        for x in 0..width {
            for y in [0, height / 2, height - 1] {
                assert_eq!(
                    norm_to_output_pixel(norm(x, width), norm(y, height), output),
                    (output.left + x as i32, y as i32),
                    "pixel {x},{y}"
                );
            }
        }
        for y in 0..height {
            assert_eq!(
                norm_to_output_pixel(norm(width - 1, width), norm(y, height), output),
                (-2, y as i32),
                "row {y}"
            );
        }
        assert_eq!(norm_to_output_pixel(65_535, 65_535, output), (-1, 944));
    }

    #[test]
    fn extended_display_offset_is_applied() {
        // Virtual display sits LEFT of the primary at -1920.
        let extended = CaptureGeometry {
            left: -1920,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let screen = VirtualScreen {
            left: -1920,
            top: 0,
            width: 3840,
            height: 1080,
        };
        // Touch at the extended display's center lands in the LEFT half of the
        // virtual screen.
        let (px, py) = norm_to_output_pixel(32_768, 32_768, extended);
        assert!((px - -960).abs() <= 1, "pixel x {px}");
        let (ax, _ay) = desktop_pixel_to_abs(px, py, screen);
        // The left display's center = 25% of the way across the dual-monitor
        // virtual screen (one pixel ≈ 17 abs units; allow ±2 px of rounding).
        assert!(
            (i32::from(ax) - 16_384).abs() <= 40,
            "abs x {ax} should be ~16384"
        );
    }

    #[test]
    fn tap_produces_move_then_click_edges() {
        let began = resolve(
            &event(KIND_TOUCH, PHASE_BEGAN, 100, 100),
            OUTPUT,
            SINGLE_SCREEN,
        );
        assert!(matches!(began[0], Injection::MoveAbs { .. }));
        assert!(matches!(began[1], Injection::LeftDown { .. }));

        let ended = resolve(
            &event(KIND_TOUCH, PHASE_ENDED, 100, 100),
            OUTPUT,
            SINGLE_SCREEN,
        );
        assert!(matches!(ended[1], Injection::LeftUp { .. }));
    }

    #[test]
    fn right_button_flag_makes_right_clicks() {
        let mut e = event(KIND_TOUCH, PHASE_BEGAN, 5, 5);
        e.buttons = 0b10;
        let injections = resolve(&e, OUTPUT, SINGLE_SCREEN);
        assert!(matches!(injections[1], Injection::RightDown { .. }));
    }

    #[test]
    fn scroll_maps_to_wheel_deltas() {
        let mut e = event(KIND_SCROLL, PHASE_MOVED, 0, 0);
        e.scroll_dy = -40;
        e.scroll_dx = 10;
        let injections = resolve(&e, OUTPUT, SINGLE_SCREEN);
        assert!(injections.contains(&Injection::Wheel { delta: -120 }));
        assert!(injections.contains(&Injection::HWheel { delta: 30 }));
    }

    #[test]
    fn pen_preserves_pressure_tilt_and_desktop_pixels_without_mouse_events() {
        let mut e = event(KIND_PENCIL, PHASE_BEGAN, 65_535, 0);
        e.input_ver = 2;
        e.pressure_x1000 = 750;
        e.tilt_x = -37;
        e.tilt_y = 62;
        let output = CaptureGeometry {
            left: -2560,
            top: -200,
            width: 2560,
            height: 1440,
        };
        assert_eq!(
            resolve(&e, output, SINGLE_SCREEN),
            vec![Injection::Pen(PenSample {
                phase: PenPhase::Down,
                x: -1,
                y: -200,
                x_norm: 65_535,
                y_norm: 0,
                pressure: 768,
                tilt_x: -37,
                tilt_y: 62,
            })]
        );
        e.phase = PHASE_MOVED;
        e.pressure_x1000 = u16::MAX;
        e.tilt_x = i16::MIN;
        e.tilt_y = i16::MAX;
        let [Injection::Pen(sample)] = resolve(&e, output, SINGLE_SCREEN)[..] else {
            panic!()
        };
        assert_eq!(
            (sample.pressure, sample.tilt_x, sample.tilt_y),
            (1024, -90, 90)
        );
        for (phase, buttons, expected) in [
            (PHASE_ENDED, 1, PenPhase::Up),
            (PHASE_CANCELLED, 1, PenPhase::Cancel),
            (PHASE_MOVED, 0, PenPhase::Hover),
            (PHASE_ENDED, 0, PenPhase::Leave),
        ] {
            e.phase = phase;
            e.buttons = buttons;
            let [Injection::Pen(sample)] = resolve(&e, output, SINGLE_SCREEN)[..] else {
                panic!()
            };
            assert_eq!((sample.phase, sample.pressure), (expected, 0));
        }
        e.input_ver = 99;
        assert!(resolve(&e, output, SINGLE_SCREEN).is_empty());
        assert_eq!(
            norm_to_output_pixel(
                65535,
                65535,
                CaptureGeometry {
                    width: 1,
                    height: 1,
                    ..output
                }
            ),
            (-2560, -200)
        );
    }

    /// Input that arrived late never presses anything, and the release of
    /// a press it dropped is dropped too, fresh or late; a late release of
    /// what the PC holds still lands, where the PC last saw it. Keys, the
    /// mouse and the Pencil alike, and nothing is left held.
    #[cfg(not(windows))]
    #[test]
    fn late_input_never_leaves_a_press_held() {
        let mut relay = InputRelay::default();
        let mut next_id = 0;
        let mut send = |relay: &mut InputRelay, mut event: InputEvent, late: bool| {
            next_id += 1;
            event.event_id = next_id;
            if late {
                relay.relay_late(7, &event, OUTPUT);
            } else {
                relay.relay(7, &event, OUTPUT);
            }
            recorder::take()
        };
        let key = |keycode, phase| InputEvent {
            keycode,
            ..event(KIND_KEY, phase, 0, 0)
        };
        let a = Injection::KeyDown {
            scan: hid_to_scancode(0x04).unwrap().0,
            extended: false,
        };
        let Injection::KeyDown { scan: a_scan, .. } = a else {
            unreachable!()
        };

        // A late press, then its release fresh or late: nothing lands.
        for late_release in [false, true] {
            assert!(send(&mut relay, key(0x04, PHASE_BEGAN), true).is_empty());
            assert!(send(&mut relay, key(0x04, PHASE_ENDED), late_release).is_empty());
        }
        // A fresh press lands, and its late release releases it.
        assert_eq!(send(&mut relay, key(0x04, PHASE_BEGAN), false), [a]);
        assert_eq!(
            send(&mut relay, key(0x04, PHASE_ENDED), true),
            [Injection::KeyUp {
                scan: a_scan,
                extended: false
            }]
        );
        // A release with no press dropped lands as before.
        assert_eq!(send(&mut relay, key(0x05, PHASE_ENDED), false).len(), 1);

        // A late touch: no button goes down, a fresh drag only moves the
        // pointer, and its fresh release lands nothing.
        assert!(send(&mut relay, event(KIND_TOUCH, PHASE_BEGAN, 10, 10), true).is_empty());
        let moved = send(&mut relay, event(KIND_TOUCH, PHASE_MOVED, 20, 20), false);
        assert!(matches!(moved.as_slice(), [Injection::MoveAbs { .. }]));
        let ended = send(&mut relay, event(KIND_TOUCH, PHASE_ENDED, 30, 30), false);
        assert!(ended.iter().all(|i| button_edge(i).is_none()), "{ended:?}");
        // A fresh press, then late moves and a late release far away: the
        // button comes up where the PC last saw the pointer.
        let pressed = send(&mut relay, event(KIND_TOUCH, PHASE_BEGAN, 100, 100), false);
        let Some(&Injection::MoveAbs { x, y }) = pressed.first() else {
            panic!("{pressed:?}")
        };
        assert!(send(
            &mut relay,
            event(KIND_TOUCH, PHASE_MOVED, 60_000, 60_000),
            true
        )
        .is_empty());
        assert_eq!(
            send(
                &mut relay,
                event(KIND_TOUCH, PHASE_ENDED, 60_000, 60_000),
                true
            ),
            [Injection::LeftUp { x, y }]
        );

        // A Pencil stroke that started late is dropped to its end.
        let pen = |phase, x| InputEvent {
            input_ver: 2,
            pressure_x1000: 500,
            ..event(KIND_PENCIL, phase, x, 100)
        };
        assert!(send(&mut relay, pen(PHASE_BEGAN, 100), true).is_empty());
        for x in [200, 300] {
            assert!(send(&mut relay, pen(PHASE_MOVED, x), false).is_empty());
        }
        assert!(send(&mut relay, pen(PHASE_ENDED, 300), false).is_empty());
        // A fresh stroke lands; late samples don't, and its late end lifts
        // the tip where it last was.
        let down = send(&mut relay, pen(PHASE_BEGAN, 400), false);
        let [Injection::Pen(down)] = down.as_slice() else {
            panic!("{down:?}")
        };
        assert!(send(&mut relay, pen(PHASE_MOVED, 900), true).is_empty());
        let up = send(&mut relay, pen(PHASE_ENDED, 900), true);
        let [Injection::Pen(up)] = up.as_slice() else {
            panic!("{up:?}")
        };
        assert_eq!(
            (up.phase, up.x, up.y, up.x_norm),
            (PenPhase::Up, down.x, down.y, down.x_norm)
        );

        // Nothing is held: dropping the relay releases nothing.
        drop(relay);
        assert!(recorder::take().is_empty());
    }

    #[cfg(not(windows))]
    #[test]
    fn a_pencil_click_cannot_end_a_fingers_right_button_drag() {
        let mut relay = InputRelay::default();
        let mut drag = event(KIND_TOUCH, PHASE_BEGAN, 100, 200);
        drag.buttons = 2;
        relay.relay(1, &drag, OUTPUT);
        assert!(matches!(
            recorder::take().last(),
            Some(Injection::RightDown { .. })
        ));

        assert!(!relay.right_click(1, NormPoint { x: 500, y: 900 }, OUTPUT));
        assert!(recorder::take().is_empty());
        relay.reset();
        assert!(matches!(&recorder::take()[..], [Injection::RightUp { .. }]));
        assert!(relay.right_click(1, NormPoint { x: 500, y: 900 }, OUTPUT));
        assert!(matches!(
            recorder::take().last(),
            Some(Injection::RightUp { .. })
        ));
    }

    #[cfg(not(windows))]
    /// Also when word that the Pencil stopped hovering was lost.
    #[test]
    fn a_right_click_comes_after_the_pencil_and_holds_nothing() {
        let output = CaptureGeometry {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let mut relay = InputRelay::default();
        let mut hover = event(KIND_PENCIL, PHASE_MOVED, 100, 100);
        (hover.input_ver, hover.buttons) = (2, 0);
        relay.relay(1, &hover, output);
        recorder::take();
        assert!(relay.right_click(1, NormPoint { x: 0, y: 65_535 }, output));
        let injected = recorder::take();
        assert!(
            matches!(
                injected[..],
                [
                    Injection::Pen(PenSample {
                        phase: PenPhase::Leave,
                        ..
                    }),
                    Injection::MoveAbs { x, y },
                    Injection::RightDown { x: down_x, y: down_y },
                    Injection::RightUp { x: up_x, y: up_y },
                ] if (x, y) == (down_x, down_y) && (x, y) == (up_x, up_y) && y > 65_000
            ),
            "{injected:?}"
        );
        relay.reset();
        assert!(recorder::take().is_empty());
    }

    #[test]
    fn a_release_orders_only_its_own_control_across_retries_and_counter_wrap() {
        for (kind, key, buttons) in [
            (KIND_MOUSE_ABS, 0, 4),
            (KIND_KEY, 0x2c, 0),
            (KIND_KEY, 0xe0, 0),
            (KIND_KEY, 0xe1, 0),
            (KIND_KEY, 0xe3, 0),
            (KIND_TOUCH, 0, 1),
        ] {
            for base in [1, u32::MAX - 1, u32::MAX] {
                let packet = |delta, phase| InputEvent {
                    event_id: base.wrapping_add(delta),
                    keycode: key,
                    buttons,
                    ..event(kind, phase, 24, 32)
                };
                let mut order = InputOrder::default();
                let down = packet(0, PHASE_BEGAN);
                let up = packet(1, PHASE_ENDED);
                assert!(order.accept(&up));
                assert!(!order.accept(&down));
                assert!(!order.accept(&up));
                assert!(order.accept(&packet(2, PHASE_BEGAN)));
                for delta in 3..14 {
                    let other = InputEvent {
                        keycode: 4,
                        event_id: base.wrapping_add(delta),
                        ..event(KIND_KEY, PHASE_BEGAN, 0, 0)
                    };
                    assert!(order.accept(&other));
                }
                // The old release is no longer one of the eight recent IDs.
                assert!(!order.accept(&up));
                assert!(order.accept(&packet(14, PHASE_ENDED)));
                assert!(!order.accept(&packet(2, PHASE_BEGAN)));
                // The first release needn't even have reached the computer.
                let mut order = InputOrder::default();
                assert!(order.accept(&down));
                assert!(order.accept(&packet(2, PHASE_BEGAN)));
                assert!(!order.accept(&up));
                assert!(order.accept(&packet(3, PHASE_CANCELLED)));
            }
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn reordering_cannot_latch_a_key_or_end_a_newer_drag() {
        for key in [0, 0x2c, 0xe0, 0xe1, 0xe3] {
            let mut relay = InputRelay::default();
            let mut send = |id: u32, phase| {
                let mut e = event(
                    if key == 0 { KIND_MOUSE_ABS } else { KIND_KEY },
                    phase,
                    (id * 100) as u16,
                    0,
                );
                e.event_id = id;
                e.keycode = key;
                e.buttons = if key == 0 { 4 } else { 0 };
                relay.relay(1, &e, OUTPUT);
            };
            for id in [2, 2, 1, 1, 2, 2, 2, 2] {
                send(id, if id == 1 { PHASE_BEGAN } else { PHASE_ENDED });
            }
            assert!(!recorder::take()
                .iter()
                .any(|i| matches!(i, Injection::KeyDown { .. } | Injection::MiddleDown { .. })));
            send(3, PHASE_BEGAN);
            send(5, PHASE_BEGAN);
            recorder::take();
            send(4, PHASE_ENDED);
            send(4, PHASE_ENDED);
            assert!(
                recorder::take().is_empty(),
                "a stale release cannot even move the pointer"
            );
            send(6, PHASE_ENDED);
            assert!(matches!(
                recorder::take().last(),
                Some(Injection::MiddleUp { .. } | Injection::KeyUp { .. })
            ));
            relay.reset();
            assert!(recorder::take().is_empty());
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn the_rest_of_a_stroke_cannot_press_on_the_right_click_menu() {
        for clean_taps in [false, true] {
            for lifted in [false, true] {
                let mut relay = InputRelay::default();
                relay.clean_taps = clean_taps;
                let mut tip = event(KIND_PENCIL, PHASE_BEGAN, 500, 900);
                tip.input_ver = 2;
                relay.relay(1, &tip, OUTPUT);
                tip.phase = PHASE_MOVED;
                tip.event_id = 2;
                tip.x_norm += 1;
                relay.relay(1, &tip, OUTPUT);
                recorder::take();

                assert!(relay.right_click(1, NormPoint { x: 500, y: 900 }, OUTPUT));
                let click = recorder::take();
                assert!(matches!(
                    click.first(),
                    Some(Injection::Pen(PenSample {
                        phase: PenPhase::Cancel,
                        ..
                    }))
                ));
                assert!(matches!(click.last(), Some(Injection::RightUp { .. })));
                for id in [3, 3, 5, 4] {
                    tip.event_id = id;
                    tip.x_norm += 1200;
                    relay.relay(1, &tip, OUTPUT);
                }
                if lifted {
                    tip.event_id = 6;
                    tip.phase = PHASE_ENDED;
                    relay.relay(1, &tip, OUTPUT);
                }
                relay.keep_pen_alive(Some(OUTPUT));
                assert!(recorder::take().is_empty());
                tip.event_id = 7;
                tip.phase = PHASE_BEGAN;
                relay.relay(1, &tip, OUTPUT);
                assert!(matches!(
                    recorder::take().as_slice(),
                    [Injection::Pen(PenSample {
                        phase: PenPhase::Down,
                        ..
                    })]
                ));
                relay.reset();
                recorder::take();
            }
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn a_lost_lift_cannot_leave_a_pen_down_during_a_drag_or_revive_it() {
        for clean_taps in [false, true] {
            let mut relay = InputRelay::default();
            relay.clean_taps = clean_taps;
            let mut pen = event(KIND_PENCIL, PHASE_BEGAN, 16, 48);
            pen.input_ver = 2;
            relay.relay(1, &pen, OUTPUT);
            let mut middle = event(KIND_MOUSE_ABS, PHASE_BEGAN, 16, 48);
            middle.event_id = 4;
            middle.buttons = 4;
            relay.relay(1, &middle, OUTPUT);
            let landed = recorder::take();
            assert!(
                matches!(
                    landed.as_slice(),
                    [
                        Injection::Pen(PenSample {
                            phase: PenPhase::Down,
                            ..
                        }),
                        Injection::Pen(PenSample {
                            phase: PenPhase::Cancel,
                            ..
                        }),
                        Injection::MoveAbs { .. },
                        Injection::MiddleDown { .. }
                    ]
                ),
                "{landed:?}"
            );
            pen.event_id = 2;
            pen.phase = PHASE_MOVED;
            relay.relay(1, &pen, OUTPUT);
            pen.phase = PHASE_ENDED;
            pen.event_id = 3;
            relay.relay(1, &pen, OUTPUT);
            relay.keep_pen_alive(Some(OUTPUT));
            assert!(recorder::take().is_empty());
            // Even if every copy of the mouse release goes missing, a
            // subsequent pen contact must begin with no drag in progress.
            pen.phase = PHASE_BEGAN;
            pen.event_id = 6;
            relay.relay(1, &pen, OUTPUT);
            assert!(matches!(
                recorder::take().as_slice(),
                [Injection::MiddleUp { .. }, Injection::Pen(_)]
            ));
            middle.phase = PHASE_ENDED;
            middle.event_id = 5;
            relay.relay(1, &middle, OUTPUT);
            assert!(recorder::take().is_empty());
            relay.reset();
            recorder::take();
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn even_a_late_handoff_or_a_release_alone_ends_the_previous_contact() {
        for phase in [PHASE_BEGAN, PHASE_ENDED] {
            let mut relay = InputRelay::default();
            relay.relay(1, &event(KIND_PENCIL, PHASE_BEGAN, 6, 9), OUTPUT);
            recorder::take();
            let edge = InputEvent {
                event_id: 4,
                buttons: 4,
                ..event(KIND_MOUSE_ABS, phase, 18, 30)
            };
            relay.relay_event(1, &edge, OUTPUT, true);
            assert!(matches!(
                recorder::take().as_slice(),
                [Injection::Pen(PenSample {
                    phase: PenPhase::Cancel,
                    ..
                })]
            ));
            relay.relay(
                1,
                &InputEvent {
                    event_id: 3,
                    ..event(KIND_PENCIL, PHASE_MOVED, 7, 9)
                },
                OUTPUT,
            );
            relay.reset();
            assert!(recorder::take().is_empty());
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn relay_resets_dedupe_on_session_change() {
        let mut relay = InputRelay::default();
        let mut e = event(KIND_TOUCH, PHASE_BEGAN, 10, 10);
        e.event_id = 1;
        relay.relay(7, &e, OUTPUT); // injected (MoveAbs + LeftDown)
        relay.relay(7, &e, OUTPUT); // duplicate edge: dropped
        relay.relay(8, &e, OUTPUT); // new session, same event_id: injected
        let recorded = recorder::take();
        assert_eq!(recorded.len(), 5);
        assert!(matches!(recorded[2], Injection::LeftUp { .. }));
        // Empty the release that Drop correctly injects for session 8 too.
        drop(relay);
        assert!(matches!(
            recorder::take().as_slice(),
            [Injection::LeftUp { .. }]
        ));

        let mut relay = InputRelay::default();
        let mut pen = event(KIND_PENCIL, PHASE_BEGAN, 100, 100);
        pen.input_ver = 2;
        pen.event_id = u32::MAX - 1;
        pen.pressure_x1000 = 500;
        relay.relay(9, &pen, OUTPUT);
        relay.relay(9, &pen, OUTPUT);
        pen.phase = PHASE_MOVED;
        pen.event_id = u32::MAX;
        relay.relay(9, &pen, OUTPUT);
        pen.event_id = 0; // wrapping IDs still advance
        pen.phase = PHASE_ENDED;
        relay.relay(9, &pen, OUTPUT);
        pen.event_id = u32::MAX;
        pen.phase = PHASE_MOVED;
        relay.relay(9, &pen, OUTPUT); // delayed sample cannot revive the stroke
        let phases: Vec<_> = recorder::take()
            .iter()
            .map(|i| match i {
                Injection::Pen(p) => p.phase,
                _ => panic!("Pencil became mouse input"),
            })
            .collect();
        assert_eq!(phases, [PenPhase::Down, PenPhase::Move, PenPhase::Up]);
        pen.event_id = 1;
        relay.relay(9, &pen, OUTPUT); // lost down recovers
        assert!(matches!(
            recorder::take().as_slice(),
            [Injection::Pen(PenSample {
                phase: PenPhase::Down,
                ..
            })]
        ));
        pen.event_id = 2;
        pen.phase = PHASE_BEGAN;
        relay.relay(9, &pen, OUTPUT); // new stroke after lost up cancels old one
        assert!(matches!(
            recorder::take().as_slice(),
            [
                Injection::Pen(PenSample {
                    phase: PenPhase::Cancel,
                    ..
                }),
                Injection::Pen(PenSample {
                    phase: PenPhase::Down,
                    ..
                })
            ]
        ));
        relay.reset();
        assert!(matches!(
            recorder::take().as_slice(),
            [Injection::Pen(PenSample {
                phase: PenPhase::Cancel,
                pressure: 0,
                ..
            })]
        ));
        relay.reset();
        assert!(recorder::take().is_empty());

        pen.event_id = 3;
        relay.relay(10, &pen, OUTPUT);
        let now = relay.last_pen_input.unwrap();
        assert!(relay
            .pen_refresh(now + std::time::Duration::from_millis(49), OUTPUT)
            .is_none());
        assert!(matches!(
            relay.pen_refresh(now + std::time::Duration::from_millis(50), OUTPUT),
            Some(Injection::Pen(PenSample {
                phase: PenPhase::Move,
                ..
            }))
        ));
        recorder::take();
        pen.event_id = 4;
        pen.phase = PHASE_ENDED;
        pen.x_norm = 200;
        relay.relay(10, &pen, OUTPUT);
        assert!(matches!(
            recorder::take().as_slice(),
            [
                Injection::Pen(PenSample {
                    phase: PenPhase::Move,
                    ..
                }),
                Injection::Pen(PenSample {
                    phase: PenPhase::Up,
                    ..
                })
            ]
        ));
        assert!(relay
            .pen_refresh(now + std::time::Duration::from_secs(1), OUTPUT)
            .is_none());
        relay.reset();
        assert!(recorder::take().is_empty());
    }

    #[test]
    fn reordered_duplicate_edges_still_dedupe() {
        // The wire sends each edge twice; the network may interleave them.
        // began(7), ended(8), began(7), ended(8) must inject one press and
        // one release, not two of each.
        let mut dedupe = EventDeduper::default();
        let mut began = event(KIND_TOUCH, PHASE_BEGAN, 0, 0);
        began.event_id = 7;
        let mut ended = event(KIND_TOUCH, PHASE_ENDED, 0, 0);
        ended.event_id = 8;

        assert!(dedupe.accept(&began));
        assert!(dedupe.accept(&ended));
        assert!(
            !dedupe.accept(&began),
            "the replayed press must not click again"
        );
        assert!(!dedupe.accept(&ended));
    }

    #[test]
    fn edge_duplicates_are_dropped_moves_pass() {
        let mut dedupe = EventDeduper::default();
        let mut began = event(KIND_TOUCH, PHASE_BEGAN, 0, 0);
        began.event_id = 7;
        assert!(dedupe.accept(&began));
        assert!(!dedupe.accept(&began), "second edge with the same id drops");

        let mut moved = event(KIND_TOUCH, PHASE_MOVED, 1, 1);
        moved.event_id = 7;
        assert!(dedupe.accept(&moved));
        assert!(dedupe.accept(&moved), "moves are not deduped");

        let mut ended = event(KIND_TOUCH, PHASE_ENDED, 2, 2);
        ended.event_id = 8;
        assert!(dedupe.accept(&ended));
    }

    #[test]
    fn keyboard_text_hover_and_middle_resolve_without_extra_clicks() {
        let mut e = event(KIND_KEY, PHASE_BEGAN, 0, 0);
        e.keycode = 0x4f;
        assert_eq!(
            resolve(&e, OUTPUT, SINGLE_SCREEN),
            vec![Injection::KeyDown {
                scan: 0x4d,
                extended: true
            }]
        );
        e.phase = PHASE_CANCELLED;
        assert_eq!(
            resolve(&e, OUTPUT, SINGLE_SCREEN),
            vec![Injection::KeyUp {
                scan: 0x4d,
                extended: true
            }]
        );
        e.keycode = 0xffff;
        assert!(resolve(&e, OUTPUT, SINGLE_SCREEN).is_empty());
        e.kind = KIND_TEXT;
        e.phase = PHASE_BEGAN;
        e.keycode = 0xd83d;
        assert_eq!(
            resolve(&e, OUTPUT, SINGLE_SCREEN),
            vec![Injection::Unicode(0xd83d)]
        );
        e.phase = PHASE_ENDED;
        assert!(resolve(&e, OUTPUT, SINGLE_SCREEN).is_empty());
        e.kind = KIND_HOVER;
        e.phase = PHASE_MOVED;
        e.buttons = 7;
        let (x, y) = desktop_pixel_to_abs(0, 0, SINGLE_SCREEN);
        assert_eq!(
            resolve(&e, OUTPUT, SINGLE_SCREEN),
            vec![Injection::MoveAbs { x, y }]
        );
        e.kind = KIND_MOUSE_ABS;
        e.buttons = 4;
        e.phase = PHASE_BEGAN;
        assert_eq!(
            resolve(&e, OUTPUT, SINGLE_SCREEN)[1],
            Injection::MiddleDown { x, y }
        );
        e.phase = PHASE_ENDED;
        assert_eq!(
            resolve(&e, OUTPUT, SINGLE_SCREEN)[1],
            Injection::MiddleUp { x, y }
        );
        e.kind = KIND_KEY;
        e.event_id = 99;
        let mut deduper = EventDeduper::default();
        assert!(deduper.accept(&e));
        assert!(!deduper.accept(&e));
    }

    #[test]
    fn held_inputs_release_once_after_disconnect() {
        let mut held = HeldInputs::default();
        held.record(&[
            Injection::KeyDown {
                scan: 0x1d,
                extended: false,
            },
            Injection::KeyDown {
                scan: 0x1d,
                extended: false,
            },
            Injection::KeyDown {
                scan: 0x2e,
                extended: false,
            },
            Injection::KeyUp {
                scan: 0x2e,
                extended: false,
            },
            Injection::MoveAbs { x: 123, y: 456 },
            Injection::MiddleDown { x: 123, y: 456 },
        ]);
        assert_eq!(
            held.release(),
            vec![
                Injection::KeyUp {
                    scan: 0x1d,
                    extended: false
                },
                Injection::MiddleUp { x: 123, y: 456 }
            ]
        );
        assert!(held.release().is_empty());
    }

    /// Windows' documented conversions, for asserting where input lands.
    /// `InjectSyntheticPointerInput` measures from the virtual screen's
    /// top-left; `SendInput` resolves `origin + abs * span / 65536`.
    fn windows_pen_landing(location: (i32, i32), screen: VirtualScreen) -> (i32, i32) {
        (screen.left + location.0, screen.top + location.1)
    }

    fn windows_mouse_landing(abs: (u16, u16), screen: VirtualScreen) -> (i32, i32) {
        (
            screen.left + (u64::from(abs.0) * u64::from(screen.width) / 65_536) as i32,
            screen.top + (u64::from(abs.1) * u64::from(screen.height) / 65_536) as i32,
        )
    }

    fn bounding(monitors: &[CaptureGeometry]) -> VirtualScreen {
        let left = monitors.iter().map(|m| m.left).min().unwrap();
        let top = monitors.iter().map(|m| m.top).min().unwrap();
        let right = monitors
            .iter()
            .map(|m| m.left + m.width as i32)
            .max()
            .unwrap();
        let bottom = monitors
            .iter()
            .map(|m| m.top + m.height as i32)
            .max()
            .unwrap();
        VirtualScreen {
            left,
            top,
            width: (right - left) as u32,
            height: (bottom - top) as u32,
        }
    }

    const fn rect(left: i32, top: i32, width: u32, height: u32) -> CaptureGeometry {
        CaptureGeometry {
            left,
            top,
            width,
            height,
        }
    }

    /// (captured output, every monitor) in physical pixels.
    fn layouts() -> Vec<(&'static str, CaptureGeometry, Vec<CaptureGeometry>)> {
        let primary = rect(0, 0, 2560, 1440);
        vec![
            (
                "single primary",
                rect(0, 0, 1920, 1080),
                vec![rect(0, 0, 1920, 1080)],
            ),
            // The 2026-10-21 report: 2560x1440 primary at 125%, mirrored,
            // with a portrait 1080x1920 monitor to its left.
            (
                "mirror primary, portrait left",
                primary,
                vec![primary, rect(-1080, -240, 1080, 1920)],
            ),
            (
                "mirror primary, monitor above",
                primary,
                vec![primary, rect(0, -1080, 1920, 1080)],
            ),
            (
                "extend VDD left of primary",
                rect(-2360, 0, 2360, 1640),
                vec![primary, rect(-2360, 0, 2360, 1640)],
            ),
            (
                "extend VDD above, primary not at the virtual origin",
                rect(-400, -1640, 2360, 1640),
                vec![
                    primary,
                    rect(-400, -1640, 2360, 1640),
                    rect(2560, 200, 1920, 1080),
                ],
            ),
            (
                "extend VDD right, mixed DPI monitors",
                rect(5120, 0, 2360, 1640),
                vec![
                    rect(0, 0, 3840, 2160),
                    rect(3840, 300, 1280, 1024),
                    rect(5120, 0, 2360, 1640),
                ],
            ),
            (
                "mirror secondary at negative origin",
                rect(-1920, -300, 1920, 1080),
                vec![rect(-1920, -300, 1920, 1080), primary],
            ),
        ]
    }

    const CORNERS_AND_CENTRE: [(u16, u16); 5] = [
        (0, 0),
        (65_535, 0),
        (0, 65_535),
        (65_535, 65_535),
        (32_768, 32_768),
    ];

    #[test]
    fn pen_lands_under_the_tip_for_every_monitor_layout() {
        for (name, output, monitors) in layouts() {
            let screen = bounding(&monitors);
            for (nx, ny) in CORNERS_AND_CENTRE {
                let mut e = event(KIND_PENCIL, PHASE_BEGAN, nx, ny);
                e.input_ver = 2;
                let [Injection::Pen(sample)] = resolve(&e, output, screen)[..] else {
                    panic!("{name}: Pencil did not resolve to one pen sample")
                };
                let target = norm_to_output_pixel(nx, ny, output);
                assert_eq!((sample.x, sample.y), target, "{name}");
                let location = desktop_pixel_to_pointer_location(sample.x, sample.y, screen);
                assert!(
                    location.0 >= 0
                        && location.1 >= 0
                        && (location.0 as u32) < screen.width
                        && (location.1 as u32) < screen.height,
                    "{name}: {location:?} is outside the virtual screen"
                );
                assert_eq!(
                    windows_pen_landing(location, screen),
                    target,
                    "{name} at {nx},{ny}"
                );
            }
        }
    }

    #[test]
    fn desktop_pen_coordinates_miss_when_the_virtual_screen_is_not_at_the_origin() {
        // 0.3.1 passed desktop pixels straight to InjectSyntheticPointerInput.
        // With the customer's portrait monitor on the left, the top-left
        // corner of the mirrored primary landed 1080 px left, on the other
        // monitor, and the bottom-right fell off the desktop (E_INVALIDARG).
        let primary = rect(0, 0, 2560, 1440);
        let screen = bounding(&[primary, rect(-1080, -240, 1080, 1920)]);
        let old = |p: (i32, i32)| windows_pen_landing(p, screen);
        assert_eq!(old((0, 0)), (-1080, -240));
        assert_eq!(old((2559, 1439)), (1479, 1199));
        let fixed = |p: (i32, i32)| {
            windows_pen_landing(desktop_pixel_to_pointer_location(p.0, p.1, screen), screen)
        };
        assert_eq!(fixed((0, 0)), (0, 0));
        assert_eq!(fixed((2559, 1439)), (2559, 1439));
    }

    #[test]
    fn mouse_input_lands_on_the_exact_pixel_for_every_layout() {
        for (name, output, monitors) in layouts() {
            let screen = bounding(&monitors);
            for (nx, ny) in CORNERS_AND_CENTRE {
                let e = event(KIND_TOUCH, PHASE_BEGAN, nx, ny);
                let injections = resolve(&e, output, screen);
                let Injection::MoveAbs { x, y } = injections[0] else {
                    panic!("{name}: touch did not start with a move")
                };
                assert_eq!(
                    windows_mouse_landing((x, y), screen),
                    norm_to_output_pixel(nx, ny, output),
                    "{name} at {nx},{ny}"
                );
            }
            // Every pixel along both axes of the output survives the round
            // trip; the 0.3.1 edge-aimed formula landed one pixel short at
            // many of them (for example the second column of a 3640 px
            // virtual screen).
            for px in output.left..output.left + output.width as i32 {
                let abs = desktop_pixel_to_abs(px, output.top, screen);
                assert_eq!(windows_mouse_landing(abs, screen).0, px, "{name} x={px}");
            }
            for py in output.top..output.top + output.height as i32 {
                let abs = desktop_pixel_to_abs(output.left, py, screen);
                assert_eq!(windows_mouse_landing(abs, screen).1, py, "{name} y={py}");
            }
        }
        // The customer's virtual screen width: 0.3.1's edge-aimed formula
        // put many columns one pixel short.
        let span = 3640;
        let screen = VirtualScreen {
            left: -1080,
            top: 0,
            width: span as u32,
            height: 1,
        };
        let edge_aimed = |rel: i64| (rel * 65_535 / (span - 1)) as u16;
        let missed = (0..span)
            .filter(|&rel| {
                windows_mouse_landing((edge_aimed(rel), 0), screen).0 != rel as i32 - 1080
            })
            .count();
        assert!(missed > 100, "edge-aimed formula missed {missed} columns");
    }

    #[test]
    fn abs_round_trip_is_exact_on_every_representable_desktop_width() {
        // Exhaustive over each width, against the truncating landing model
        // documented on desktop_pixel_to_abs, with negative origins.
        let centre_only = |rel: i64, span: i64| ((2 * rel + 1) * 65_536 / (2 * span)).min(65_535);
        for (span, origin) in [
            (1u32, 0),
            (2, -1),
            (1920, 0),
            (3640, -1080),
            (8092, -2732),
            (32_767, -100),
            (32_768, -16_384),
            (32_769, 0),
            (38_400, -15_360),
            (60_000, -30_000),
            (65_535, -1),
            (65_536, -32_768),
        ] {
            let screen = VirtualScreen {
                left: origin,
                top: origin,
                width: span,
                height: span,
            };
            let mut centre_misses = 0;
            for rel in 0..i64::from(span) {
                let pixel = origin + rel as i32;
                let abs = desktop_pixel_to_abs(pixel, pixel, screen);
                assert_eq!(
                    windows_mouse_landing(abs, screen),
                    (pixel, pixel),
                    "span {span} origin {origin} pixel {pixel}"
                );
                let old = centre_only(rel, i64::from(span)) as u16;
                if windows_mouse_landing((old, old), screen).0 != pixel {
                    centre_misses += 1;
                }
            }
            if span == 38_400 {
                // The reviewer's case: pixel -15357 used to land on -15358.
                assert_eq!(centre_misses, 5_120);
                let abs = desktop_pixel_to_abs(-15_357, 0, screen);
                assert_eq!(windows_mouse_landing(abs, screen).0, -15_357);
            }
        }
        // Wider than 65,536 px: some pixels cannot be addressed; never more
        // than one pixel off, and still monotonic.
        let screen = VirtualScreen {
            left: -40_000,
            top: 0,
            width: 80_000,
            height: 1,
        };
        let mut previous = i32::MIN;
        for pixel in -40_000..40_000 {
            let landed = windows_mouse_landing(desktop_pixel_to_abs(pixel, 0, screen), screen).0;
            assert!((landed - pixel).abs() <= 1, "pixel {pixel} landed {landed}");
            assert!(landed >= previous);
            previous = landed;
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn keepalive_remaps_a_still_pencil_when_the_capture_rect_moves() {
        // The reviewer's case: a 2360x1640 output moves from left=2560 to
        // left=-2360 while the Pencil is held still.
        let before = rect(2560, 0, 2360, 1640);
        let after = rect(-2360, 0, 2360, 1640);
        let mut relay = InputRelay::default();
        let mut e = event(KIND_PENCIL, PHASE_BEGAN, 32_768, 32_768);
        e.input_ver = 2;
        e.pressure_x1000 = 500;
        relay.relay(1, &e, before);
        let [Injection::Pen(down)] = recorder::take()[..] else {
            panic!("expected one pen down")
        };
        assert_eq!((down.x, down.y), (3739, 819));
        // Stationary: only the refresh tick runs. It must follow the display
        // and log the new geometry without any input event.
        relay.last_pen_input =
            std::time::Instant::now().checked_sub(std::time::Duration::from_millis(60));
        relay.keep_pen_alive(Some(after));
        assert_eq!(
            recorder::take(),
            [Injection::Pen(PenSample {
                phase: PenPhase::Move,
                x: -1181,
                y: 819,
                ..down
            })]
        );
        assert_eq!(relay.logged_mapping.unwrap().output, after);
        // A disconnect now releases where the contact actually is.
        relay.reset();
        assert!(matches!(
            recorder::take().as_slice(),
            [Injection::Pen(PenSample {
                phase: PenPhase::Cancel,
                x: -1181,
                y: 819,
                ..
            })]
        ));
        // Without geometry the refresh does nothing rather than guess.
        let mut relay = InputRelay::default();
        relay.relay(2, &e, before);
        recorder::take();
        relay.last_pen_input =
            std::time::Instant::now().checked_sub(std::time::Duration::from_millis(60));
        relay.keep_pen_alive(None);
        assert!(recorder::take().is_empty());
        relay.reset();
        recorder::take();
    }

    #[cfg(not(windows))]
    #[test]
    fn a_moved_pencil_after_a_remap_lifts_where_it_is() {
        let before = rect(0, 0, 1920, 1080);
        let after = rect(-1920, 0, 1920, 1080);
        let mut relay = InputRelay::default();
        let mut e = event(KIND_PENCIL, PHASE_BEGAN, 0, 0);
        e.input_ver = 2;
        e.event_id = 1;
        relay.relay(1, &e, before);
        relay.last_pen_input =
            std::time::Instant::now().checked_sub(std::time::Duration::from_millis(60));
        relay.keep_pen_alive(Some(after));
        recorder::take();
        e.event_id = 2;
        e.phase = PHASE_ENDED;
        relay.relay(1, &e, after);
        let phases: Vec<_> = recorder::take()
            .into_iter()
            .map(|i| match i {
                Injection::Pen(p) => (p.phase, p.x, p.y),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(phases, [(PenPhase::Up, -1920, 0)]);
    }

    /// A tap that drifts by some pixels, sample by sample.
    #[cfg(not(windows))]
    fn drifting_tap(clean_taps: bool, late: bool) -> (InputRelay, Vec<(PenPhase, i32)>) {
        recorder::take();
        let mut relay = InputRelay::default();
        relay.clean_taps = clean_taps;
        let mut landed = Vec::new();
        for (id, phase) in [PHASE_BEGAN, PHASE_MOVED, PHASE_MOVED, PHASE_ENDED]
            .into_iter()
            .enumerate()
        {
            let mut e = event(KIND_PENCIL, phase, 30_000 + 40 * id as u16, 100);
            e.input_ver = 2;
            e.event_id = id as u32 + 1;
            relay.relay_event(1, &e, rect(0, 0, 2420, 1668), late && phase == PHASE_ENDED);
            // The copy sent against loss.
            relay.relay_event(1, &e, rect(0, 0, 2420, 1668), false);
            landed.extend(recorder::take().into_iter().map(|landed| match landed {
                Injection::Pen(pen) => (pen.phase, pen.x),
                other => panic!("unexpected {other:?}"),
            }));
        }
        (relay, landed)
    }

    #[cfg(not(windows))]
    #[test]
    fn a_tap_stays_where_it_began_only_while_nobody_draws() {
        use PenPhase::{Down, Move, Up};
        let stays = [(Down, 1107), (Move, 1107), (Move, 1107), (Up, 1107)];
        assert_eq!(drifting_tap(true, false).1, stays);
        let drifts = [(Down, 1107), (Move, 1108), (Move, 1110), (Move, 1111)];
        let mut drifts = drifts.to_vec();
        drifts.push((Up, 1111));
        assert_eq!(drifting_tap(false, false).1, drifts);
    }

    /// A lift that comes late only ends what the PC holds, after the moves
    /// that waited.
    #[cfg(not(windows))]
    #[test]
    fn a_late_lift_ends_a_tap_whose_moves_waited() {
        use PenPhase::{Down, Move, Up};
        let landed = [(Down, 1107), (Move, 1108), (Move, 1110), (Up, 1110)];
        assert_eq!(drifting_tap(true, true).1, landed);
    }

    #[cfg(not(windows))]
    #[test]
    fn moves_that_wait_land_before_the_session_ends_and_when_their_time_is_over() {
        recorder::take();
        let output = rect(0, 0, 2420, 1668);
        let begin = || {
            let mut relay = InputRelay::default();
            relay.clean_taps = true;
            for (id, phase) in [(1, PHASE_BEGAN), (2, PHASE_MOVED)] {
                let mut e = event(KIND_PENCIL, phase, 30_000 + 40 * id, 100);
                e.input_ver = 2;
                e.event_id = u32::from(id);
                relay.relay(1, &e, output);
            }
            assert_eq!(recorder::take().len(), 1);
            assert!(relay.pen_tick_needed());
            relay
        };
        let phases = || -> Vec<PenPhase> {
            let landed = recorder::take().into_iter();
            landed
                .map(|landed| match landed {
                    Injection::Pen(pen) => pen.phase,
                    other => panic!("unexpected {other:?}"),
                })
                .collect()
        };
        // Somebody draws by then: nothing is left out.
        let mut relay = begin();
        relay.clean_taps = false;
        relay.reset();
        assert_eq!(phases(), [PenPhase::Move, PenPhase::Cancel]);
        let mut relay = begin();
        std::thread::sleep(std::time::Duration::from_millis(155));
        relay.keep_pen_alive(Some(output));
        assert_eq!(phases()[0], PenPhase::Move);
        assert!(!relay.pen_tick_needed());
    }

    /// Everything is released in the middle of a touch: the finger ends at
    /// once. What was said before that still counts for nothing after it, and
    /// the next touch counts.
    #[cfg(not(windows))]
    #[test]
    fn a_release_of_everything_ends_the_fingers_at_once_and_old_words_stay_old() {
        use eternal_wire::v2::control::{Finger, FingerPhase};
        let output = rect(0, 0, 1920, 1080);
        recorder::take();
        let mut relay = InputRelay::default();
        let say = |relay: &mut InputRelay, number, contact| {
            let finger = Finger {
                contact,
                phase: FingerPhase::Down,
                x_norm: 100,
                y_norm: 100,
                radius: 0,
            };
            let fingers = Fingers {
                number,
                client_time_us: 1,
                fingers: vec![finger],
            };
            relay.fingers(1, &fingers, output, false);
            recorder::take()
                .into_iter()
                .map(|landed| match landed {
                    Injection::Touch(contact) => Some(contact.phase),
                    Injection::TouchGone => None,
                    other => panic!("unexpected {other:?}"),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(say(&mut relay, 7, 1), [Some(TouchPhase::Down)]);
        relay.reset();
        assert_eq!(recorder::take(), [Injection::TouchGone]);
        assert_eq!(say(&mut relay, 6, 2), []);
        assert_eq!(say(&mut relay, 8, 1), [], "held through it");
        assert_eq!(say(&mut relay, 9, 2), [Some(TouchPhase::Down)]);
    }

    /// The Pencil comes down beside a resting finger. Whenever the word that
    /// ends the finger comes, the finger ends without a tap, and the Pencil's
    /// tap waits for its end all the same.
    #[cfg(not(windows))]
    #[test]
    fn a_pencil_tap_stays_where_it_began_while_fingers_end() {
        use eternal_wire::v2::control::{Finger, FingerPhase};
        use PenPhase::{Down, Move, Up};
        let output = rect(0, 0, 2420, 1668);
        let fingers = |number, contact, phase| Fingers {
            number,
            client_time_us: 1,
            fingers: vec![Finger {
                contact,
                phase,
                x_norm: 20_000,
                y_norm: 100,
                radius: 0,
            }],
        };
        for ends_before in 0..=4 {
            recorder::take();
            let mut relay = InputRelay::default();
            relay.clean_taps = true;
            relay.fingers(1, &fingers(1, 1, FingerPhase::Down), output, false);
            let phases = [PHASE_BEGAN, PHASE_MOVED, PHASE_MOVED, PHASE_ENDED];
            for id in 0..=phases.len() {
                if id == ends_before {
                    // Named again, as the iPad does it.
                    relay.fingers(1, &fingers(2, 1, FingerPhase::Cancelled), output, false);
                    relay.fingers(1, &fingers(3, 1, FingerPhase::Cancelled), output, false);
                }
                if let Some(&phase) = phases.get(id) {
                    let mut e = event(KIND_PENCIL, phase, 30_000 + 40 * id as u16, 100);
                    e.input_ver = 2;
                    e.event_id = id as u32 + 1;
                    relay.relay(1, &e, output);
                }
                relay.keep_fingers_alive(Some(output));
            }
            relay.fingers(1, &fingers(4, 2, FingerPhase::Down), output, false);

            let (mut pen, mut touch) = (Vec::new(), Vec::new());
            for landed in recorder::take() {
                match landed {
                    Injection::Pen(sample) => pen.push((sample.phase, sample.x)),
                    // Resting fingers are named again, by the clock.
                    Injection::Touch(contact) if contact.phase == TouchPhase::Move => {}
                    Injection::Touch(contact) => touch.push(Some(contact.phase)),
                    Injection::TouchGone => touch.push(None),
                    other => panic!("unexpected {other:?}"),
                }
            }
            let stays = [(Down, 1107), (Move, 1107), (Move, 1107), (Up, 1107)];
            assert_eq!(pen, stays, "ended before {ends_before}");
            let ends = [Some(TouchPhase::Down), None, Some(TouchPhase::Down)];
            assert_eq!(touch, ends, "ended before {ends_before}");
        }
    }

    /// What lands of a contact that ends without a lift, after `rests` with a
    /// tip that ends up `away` from where it came down, and then a tap.
    #[cfg(not(windows))]
    fn unlifted(clean_taps: bool, rests: u64, away: u16, end: Option<u8>) -> Vec<(PenPhase, i32)> {
        recorder::take();
        let output = rect(0, 0, 2420, 1668);
        let mut relay = InputRelay::default();
        relay.clean_taps = clean_taps;
        let mut number = 0;
        let mut send = |relay: &mut InputRelay, phase, x, at_ms: u64| {
            number += 1;
            let mut e = event(KIND_PENCIL, phase, x, 100);
            (e.input_ver, e.event_id, e.client_time_us) = (2, number, at_ms * 1000);
            relay.relay(1, &e, output);
        };
        send(&mut relay, PHASE_BEGAN, 30_000, 1000);
        send(&mut relay, PHASE_MOVED, 30_000 + away, 1010);
        if rests > 0 {
            send(&mut relay, PHASE_MOVED, 30_000 + away, 1010 + rests);
        }
        match end {
            Some(phase) => send(&mut relay, phase, 30_000 + away, 1020 + rests),
            // The connection is gone.
            None => relay.reset(),
        }
        // Nothing of it comes later.
        std::thread::sleep(std::time::Duration::from_millis(155));
        relay.keep_pen_alive(Some(output));
        send(&mut relay, PHASE_BEGAN, 40_000, 9000);
        send(&mut relay, PHASE_ENDED, 40_000, 9050);
        let landed = recorder::take().into_iter();
        landed
            .map(|landed| match landed {
                Injection::Pen(pen) => (pen.phase, pen.x),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    }

    #[cfg(not(windows))]
    #[test]
    fn a_tip_that_ends_where_it_came_down_without_a_lift_leaves_nothing() {
        use PenPhase::{Cancel, Down, Forget, Move, Up};
        let next = [(Down, 1476), (Up, 1476)];
        let landed = |clean, rests, away, end, first: &[(PenPhase, i32)]| {
            let what = format!("clean {clean}, rests {rests} ms, {away} away, ends {end:?}");
            let expected = [first, &next].concat();
            assert_eq!(unlifted(clean, rests, away, end), expected, "{what}");
        };
        for end in [None, Some(PHASE_CANCELLED)] {
            // A tap. Its move still waited, and goes with it.
            landed(true, 0, 60, end, &[(Down, 1107), (Forget, 1107)]);
            // A tip that rested, which would open a menu.
            let rested = [(Down, 1107), (Move, 1109), (Move, 1109), (Forget, 1109)];
            landed(true, 2000, 60, end, &rested);
            // It has left: a stroke, which ends where it is.
            let stroke = [(Down, 1107), (Move, 1144), (Cancel, 1144)];
            landed(true, 0, 1000, end, &stroke);
            // Somebody draws.
            let dot = [(Down, 1107), (Move, 1109), (Cancel, 1109)];
            landed(false, 0, 60, end, &dot);
        }
        // The lift was lost, but it was one.
        let lost = [(Down, 1107), (Move, 1109), (Cancel, 1109)];
        // The second one is refreshed while it rests, and its lift is lost too.
        let second = [(Down, 1109), (Move, 1109), (Cancel, 1109)];
        let lost = [lost, second].concat();
        landed(true, 0, 60, Some(PHASE_BEGAN), &lost);
    }

    #[cfg(not(windows))]
    #[test]
    fn mapping_is_logged_per_session_and_on_geometry_change() {
        let mut relay = InputRelay::default();
        let mut e = event(KIND_HOVER, PHASE_MOVED, 100, 100);
        relay.relay(1, &e, OUTPUT);
        let first = relay.logged_mapping.expect("mapping logged");
        assert_eq!(first.output, OUTPUT);
        assert_eq!(first.pen_path, PenPath::Recorder);
        // A resolution change republishes the capture rect; the very next
        // event maps onto the new rect and logs it.
        let resized = rect(0, 0, 2360, 1640);
        e.x_norm = 65_535;
        relay.relay(1, &e, resized);
        assert_eq!(relay.logged_mapping.unwrap().output, resized);
        assert!(matches!(
            recorder::take().last(),
            Some(Injection::MoveAbs { .. })
        ));
        relay.reset();
        assert!(relay.logged_mapping.is_none(), "a new session logs again");
        recorder::take();
    }

    /// Windows for `inject_like_windows`: every frame gets `outcome`, and
    /// is recorded as the injector would build it.
    #[cfg(not(windows))]
    struct RecordingTarget {
        screen: VirtualScreen,
        outcome: pen_contact::Outcome,
        frames: Vec<pen_contact::PointerFrame>,
        recreated: usize,
    }

    #[cfg(not(windows))]
    thread_local! {
        /// The time for every `RecordingTarget`, so frames stay spaced
        /// across batches.
        static CLOCK: std::cell::Cell<std::time::Instant> =
            std::cell::Cell::new(std::time::Instant::now());
    }

    #[cfg(not(windows))]
    impl pen_contact::PenTarget for RecordingTarget {
        fn screen(&self) -> VirtualScreen {
            self.screen
        }

        /// Frames here are never close enough to be held back for their
        /// spacing: each takes `FRAME_SPACING`.
        fn now(&self) -> std::time::Instant {
            CLOCK.get()
        }

        fn inject(
            &mut self,
            frame: PenSample,
            _: pen_contact::PointerKind,
        ) -> pen_contact::Outcome {
            CLOCK.set(CLOCK.get() + pen_contact::FRAME_SPACING);
            self.frames
                .push(pen_contact::PointerFrame::new(frame, self.screen));
            self.outcome
        }

        fn recreate(&mut self) {
            self.recreated += 1;
        }

        fn replace(&mut self) -> bool {
            self.recreated += 1;
            true
        }

        fn give_up(&mut self) {
            self.recreated += 1;
        }
    }

    /// Send the relay's recorded pen batch the way `windows_inject.rs` does,
    /// without Win32: the refresh tick flushes first, as `keep_pen_alive`
    /// does, then each sample goes through `PenContact` and every frame is
    /// built against the virtual screen at injection.
    #[cfg(not(windows))]
    fn inject_like_windows(
        contact: &mut pen_contact::PenContact,
        output: CaptureGeometry,
        screen: VirtualScreen,
        outcome: pen_contact::Outcome,
        tick: bool,
    ) -> Vec<pen_contact::PointerFrame> {
        let mut target = RecordingTarget {
            screen,
            outcome,
            frames: Vec::new(),
            recreated: 0,
        };
        if tick {
            contact.flush(Some(output), std::time::Instant::now(), &mut target);
        }
        for injection in recorder::take() {
            let Injection::Pen(sample) = injection else {
                panic!("expected only pen input, got {injection:?}");
            };
            contact.deliver(sample, Some(output), std::time::Instant::now(), &mut target);
        }
        assert_eq!(target.recreated, 0);
        target.frames
    }

    #[cfg(not(windows))]
    #[test]
    fn a_down_windows_was_not_ready_for_starts_where_the_display_moved() {
        use pen_contact::{pointer_flag as flag, Outcome, PenContact, PointerFrame};
        // A 2360x1640 output right of a 2560x1440 primary moves to its left
        // while Windows is not ready for the down.
        let primary = rect(0, 0, 2560, 1440);
        let (before, after) = (rect(2560, 0, 2360, 1640), rect(-2360, 0, 2360, 1640));
        let (screen_before, screen_after) =
            (bounding(&[primary, before]), bounding(&[after, primary]));
        let mut relay = InputRelay::default();
        let mut contact = PenContact::default();
        let mut e = event(KIND_PENCIL, PHASE_BEGAN, 32_768, 32_768);
        e.input_ver = 2;
        e.pressure_x1000 = 500;
        relay.relay(1, &e, before);
        let mut frames = inject_like_windows(
            &mut contact,
            before,
            screen_before,
            Outcome::NotReady,
            false,
        );
        relay.last_pen_input =
            std::time::Instant::now().checked_sub(std::time::Duration::from_millis(60));
        relay.keep_pen_alive(Some(after));
        frames.extend(inject_like_windows(
            &mut contact,
            after,
            screen_after,
            Outcome::Injected,
            true,
        ));
        e.event_id = 2;
        e.phase = PHASE_ENDED;
        relay.relay(1, &e, after);
        frames.extend(inject_like_windows(
            &mut contact,
            after,
            screen_after,
            Outcome::Injected,
            false,
        ));
        let contact_flags = flag::INRANGE | flag::INCONTACT | flag::FIRSTBUTTON | flag::PRIMARY;
        let frame = |flags, location, pressure| PointerFrame {
            flags,
            location,
            pressure,
            tilt_x: 0,
            tilt_y: 0,
        };
        // Desktop (3739, 819) before the move, (-1181, 819) after it, which
        // is (1179, 819) on the virtual screen that now starts at -2360.
        assert_eq!(
            frames,
            [
                frame(flag::DOWN | contact_flags, (3739, 819), 512),
                frame(flag::DOWN | contact_flags, (1179, 819), 512),
                frame(flag::UPDATE | contact_flags, (1179, 819), 512),
                frame(flag::UP | flag::PRIMARY, (1179, 819), 0),
            ]
        );
        assert!(contact.pending().is_none());
    }

    #[cfg(not(windows))]
    #[test]
    fn a_stroke_windows_never_received_is_not_sent_after_the_session_ends() {
        // The reviewer's case, through the relay. On Windows the relay's
        // reset resets the pen device, as `reset_like_windows` does here.
        use pen_contact::{Outcome, PenContact};
        let reset_like_windows = |contact: &mut PenContact| {
            let mut target = RecordingTarget {
                screen: SINGLE_SCREEN,
                outcome: Outcome::Injected,
                frames: Vec::new(),
                recreated: 0,
            };
            contact.reset(&mut target);
            (target.frames, target.recreated)
        };
        for takeover in [false, true] {
            let mut relay = InputRelay::default();
            let mut contact = PenContact::default();
            let mut e = event(KIND_PENCIL, PHASE_BEGAN, 32_768, 32_768);
            e.input_ver = 2;
            relay.relay(7, &e, OUTPUT);
            inject_like_windows(
                &mut contact,
                OUTPUT,
                SINGLE_SCREEN,
                Outcome::NotReady,
                false,
            );
            e.event_id = 2;
            e.phase = PHASE_ENDED;
            relay.relay(7, &e, OUTPUT);
            inject_like_windows(
                &mut contact,
                OUTPUT,
                SINGLE_SCREEN,
                Outcome::NotReady,
                false,
            );
            if takeover {
                // A new session's first event resets the old one.
                let hover = event(KIND_HOVER, PHASE_MOVED, 0, 0);
                relay.relay(8, &hover, OUTPUT);
                assert!(matches!(
                    recorder::take().as_slice(),
                    [Injection::MoveAbs { .. }]
                ));
            } else {
                relay.reset();
                assert!(recorder::take().is_empty(), "the relay holds no pen");
            }
            // Windows never accepted the down, so nothing is ended; a fresh
            // device replaces the one still refusing it.
            assert_eq!(reset_like_windows(&mut contact), (Vec::new(), 1));
            let replayed =
                inject_like_windows(&mut contact, OUTPUT, SINGLE_SCREEN, Outcome::Injected, true);
            assert!(
                replayed.is_empty(),
                "replayed after session reset: {replayed:?}"
            );
        }
    }

    /// `resolve` as it was before the neutral split, verbatim.
    fn legacy_resolve(
        event: &InputEvent,
        output: CaptureGeometry,
        screen: VirtualScreen,
    ) -> Vec<Injection> {
        if event.input_ver != 1 && !(event.input_ver == 2 && event.kind == KIND_PENCIL) {
            return Vec::new();
        }
        let (px, py) = norm_to_output_pixel(event.x_norm, event.y_norm, output);
        let (ax, ay) = desktop_pixel_to_abs(px, py, screen);

        match event.kind {
            KIND_PENCIL => {
                let contact = event.input_ver == 1 || event.buttons & 1 != 0;
                let phase = match (event.phase, contact) {
                    (PHASE_BEGAN, true) => PenPhase::Down,
                    (PHASE_MOVED, true) => PenPhase::Move,
                    (PHASE_ENDED, true) => PenPhase::Up,
                    (PHASE_CANCELLED, true) => PenPhase::Cancel,
                    (PHASE_MOVED, false) => PenPhase::Hover,
                    (PHASE_ENDED | PHASE_CANCELLED, false) => PenPhase::Leave,
                    _ => return Vec::new(),
                };
                vec![Injection::Pen(PenSample {
                    phase,
                    x: px,
                    y: py,
                    x_norm: event.x_norm,
                    y_norm: event.y_norm,
                    pressure: if matches!(phase, PenPhase::Down | PenPhase::Move) {
                        (u32::from(event.pressure_x1000.min(1000)) * 1024 + 500) / 1000
                    } else {
                        0
                    },
                    tilt_x: i32::from(event.tilt_x.clamp(-90, 90)),
                    tilt_y: i32::from(event.tilt_y.clamp(-90, 90)),
                })]
            }
            KIND_TOUCH | KIND_MOUSE_ABS => {
                let right_button = event.buttons & 0b10 != 0;
                let middle_button = event.buttons & 0b100 != 0;
                match event.phase {
                    PHASE_BEGAN => {
                        if middle_button {
                            vec![
                                Injection::MoveAbs { x: ax, y: ay },
                                Injection::MiddleDown { x: ax, y: ay },
                            ]
                        } else if right_button {
                            vec![
                                Injection::MoveAbs { x: ax, y: ay },
                                Injection::RightDown { x: ax, y: ay },
                            ]
                        } else {
                            vec![
                                Injection::MoveAbs { x: ax, y: ay },
                                Injection::LeftDown { x: ax, y: ay },
                            ]
                        }
                    }
                    PHASE_MOVED => vec![Injection::MoveAbs { x: ax, y: ay }],
                    PHASE_ENDED | PHASE_CANCELLED => {
                        if middle_button {
                            vec![
                                Injection::MoveAbs { x: ax, y: ay },
                                Injection::MiddleUp { x: ax, y: ay },
                            ]
                        } else if right_button {
                            vec![
                                Injection::MoveAbs { x: ax, y: ay },
                                Injection::RightUp { x: ax, y: ay },
                            ]
                        } else {
                            vec![
                                Injection::MoveAbs { x: ax, y: ay },
                                Injection::LeftUp { x: ax, y: ay },
                            ]
                        }
                    }
                    _ => Vec::new(),
                }
            }
            KIND_HOVER if event.phase == PHASE_MOVED => vec![Injection::MoveAbs { x: ax, y: ay }],
            KIND_KEY => {
                let Some((scan, extended)) = hid_to_scancode(event.keycode) else {
                    return Vec::new();
                };
                match event.phase {
                    PHASE_BEGAN => vec![Injection::KeyDown { scan, extended }],
                    PHASE_ENDED | PHASE_CANCELLED => vec![Injection::KeyUp { scan, extended }],
                    _ => Vec::new(),
                }
            }
            KIND_TEXT if event.phase == PHASE_BEGAN => vec![Injection::Unicode(event.keycode)],
            KIND_SCROLL => {
                let mut injections = vec![Injection::MoveAbs { x: ax, y: ay }];
                if event.scroll_dy != 0 {
                    injections.push(Injection::Wheel {
                        delta: scroll_to_wheel(event.scroll_dy),
                    });
                }
                if event.scroll_dx != 0 {
                    injections.push(Injection::HWheel {
                        delta: scroll_to_wheel(event.scroll_dx),
                    });
                }
                injections
            }
            _ => Vec::new(),
        }
    }

    #[test]
    fn windows_output_is_unchanged_by_the_neutral_split() {
        // Every kind, phase, button mask and version, over each layout, with
        // edge and odd wire values, keys across the whole usage range, and
        // out-of-range pressure, tilt and scroll.
        let mut checked = 0u32;
        for (_, output, monitors) in layouts() {
            let screen = bounding(&monitors);
            for kind in 0..=7u8 {
                for phase in 0..=4u8 {
                    for buttons in [0u8, 1, 2, 3, 4, 6, 7] {
                        for input_ver in [0u8, 1, 2, 3] {
                            for (i, (x, y)) in
                                [(0, 0), (65_535, 65_535), (32_768, 1), (12_345, 54_321)]
                                    .into_iter()
                                    .enumerate()
                            {
                                let mut e = event(kind, phase, x, y);
                                e.buttons = buttons;
                                e.input_ver = input_ver;
                                e.keycode = [0x04, 0x4f, 0xe7, 0x66, 0xffff, 0xd83d]
                                    [(i + usize::from(kind)) % 6];
                                e.pressure_x1000 =
                                    [0, 1, 999, 1000, 1001, u16::MAX][(i + usize::from(phase)) % 6];
                                e.tilt_x = [i16::MIN, -91, -90, 0, 37, i16::MAX]
                                    [(i + usize::from(buttons)) % 6];
                                e.tilt_y = [i16::MAX, 90, 91, -1][i % 4];
                                e.scroll_dx = [0, 1, -40, i16::MIN][i % 4];
                                e.scroll_dy = [i16::MAX, 0, 7, -1][(i + 1) % 4];
                                assert_eq!(
                                    resolve(&e, output, screen),
                                    legacy_resolve(&e, output, screen),
                                    "{e:?}"
                                );
                                checked += 1;
                            }
                        }
                    }
                }
            }
        }
        for usage in 0..=u16::MAX {
            let mut e = event(KIND_KEY, PHASE_BEGAN, 0, 0);
            e.keycode = usage;
            assert_eq!(
                resolve(&e, OUTPUT, SINGLE_SCREEN),
                legacy_resolve(&e, OUTPUT, SINGLE_SCREEN)
            );
        }
        assert!(checked > 30_000, "{checked}");
    }
}
