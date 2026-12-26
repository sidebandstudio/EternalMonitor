//! Fingers through the host's own input thread into two small windows of this
//! test: one takes pointer messages, as newer programs do, and one leaves
//! them to Windows, which makes mouse messages and gestures of them. Then
//! into one in each corner of each monitor. It needs
//! a signed-in session that nobody uses, so it only runs when asked for:
//!
//!     cargo test -p eternal-host --test windows_touch fingers -- --ignored --nocapture
//!
//! With `ring` in place of `fingers` a pen moves under the ring of a graphics
//! tablet instead, and the test says what the ring costs.
//!
//! It touches nothing but its own windows, which never take the focus, puts
//! the mouse pointer back, and ends as soon as someone uses the mouse or
//! keyboard.
#![cfg(windows)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eternal_host::input::windows_inject::{become_per_monitor_dpi_aware, virtual_screen};
use eternal_host::input::{
    CaptureGeometry, InputRelay, InputThread, Touch, KIND_PENCIL, PHASE_BEGAN, PHASE_ENDED,
    PHASE_MOVED,
};
use eternal_wire::v2::control::{Finger, FingerPhase, Fingers, InputEvent};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    Ellipse, EnumDisplayMonitors, GetDC, GetStockObject, ReleaseDC, HBRUSH, HDC, HMONITOR,
    WHITE_BRUSH,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Controls::{
    CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, POINTER_FEEDBACK_DEFAULT,
    POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::Input::Pointer::{
    GetPointerInfo, InjectSyntheticPointerInput, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
    POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_INFO, POINTER_TOUCH_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorInfo,
    GetCursorPos, GetForegroundWindow, GetWindowDisplayAffinity, GetWindowRect, IsWindowVisible,
    PeekMessageW, RegisterClassW, SetCursorPos, ShowWindow, WindowFromPoint, CURSORINFO,
    CURSOR_SHOWING, MSG, PM_REMOVE, PT_TOUCH, SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WM_CONTEXTMENU,
    WM_GESTURE, WM_INPUT, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_POINTERCAPTURECHANGED,
    WM_POINTERDOWN, WM_POINTERUP, WM_POINTERUPDATE, WM_RBUTTONDOWN, WM_RBUTTONUP, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// Not in the features the host has.
mod user32 {
    use super::{HWND, LPARAM};
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Default)]
    pub struct GestureInfo {
        pub size: u32,
        pub flags: u32,
        pub id: u32,
        pub target: isize,
        pub location: [i16; 2],
        pub instance: u32,
        pub sequence: u32,
        pub arguments: u64,
        pub extra: u32,
    }
    #[repr(C)]
    pub struct RawDevice {
        pub page: u16,
        pub usage: u16,
        pub flags: u32,
        pub target: HWND,
    }
    #[link(name = "user32")]
    extern "system" {
        pub fn GetGestureInfo(gesture: LPARAM, info: *mut GestureInfo) -> i32;
        pub fn RegisterRawInputDevices(devices: *const RawDevice, count: u32, size: u32) -> i32;
        pub fn GetRawInputData(
            input: LPARAM,
            command: u32,
            data: *mut c_void,
            size: *mut u32,
            header: u32,
        ) -> u32;
    }
}

const GESTURE_ZOOM: u32 = 3;
const GESTURE_PAN: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    Down(u32),
    Update(u32),
    Up {
        id: u32,
        cancelled: bool,
    },
    LostCapture(u32),
    /// What Windows says of a finger that ended, besides the message.
    Ended(u32),
    Mouse(&'static str),
    Gesture(u32),
}

static SEEN: Mutex<Vec<(Instant, Seen)>> = Mutex::new(Vec::new());
static SOMEBODY: AtomicBool = AtomicBool::new(false);

fn note(seen: Seen) {
    SEEN.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((Instant::now(), seen));
}

fn take() -> Vec<(Instant, Seen)> {
    std::mem::take(&mut SEEN.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Notes what every window hears, and shows each finger.
unsafe extern "system" fn new_program(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let id = (w.0 & 0xFFFF) as u32;
    match message {
        WM_POINTERDOWN => note(Seen::Down(id)),
        WM_POINTERUPDATE => {
            note(Seen::Update(id));
            let dc = GetDC(window);
            let mut info = POINTER_INFO::default();
            if GetPointerInfo(id, &mut info).is_ok() {
                let mut at = info.ptPixelLocation;
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(window, &mut at);
                let _ = Ellipse(dc, at.x - 12, at.y - 12, at.x + 12, at.y + 12);
            }
            ReleaseDC(window, dc);
        }
        WM_POINTERUP => {
            // In the message itself, as `IS_POINTER_CANCELED_WPARAM` reads it.
            let cancelled = (w.0 >> 16) as u32 & POINTER_FLAG_CANCELED.0 != 0;
            note(Seen::Up { id, cancelled });
            let mut info = POINTER_INFO::default();
            if GetPointerInfo(id, &mut info).is_ok() {
                note(Seen::Ended(info.pointerFlags.0));
            }
        }
        WM_POINTERCAPTURECHANGED => note(Seen::LostCapture(id)),
        _ => return old_program(window, message, w, l),
    }
    LRESULT(0)
}

/// Takes a pen and paints nothing: only the ring gives Windows work.
unsafe extern "system" fn still_program(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    match message {
        WM_POINTERDOWN | WM_POINTERUPDATE | WM_POINTERUP => note(Seen::Update(0)),
        _ => return DefWindowProcW(window, message, w, l),
    }
    LRESULT(0)
}

unsafe extern "system" fn old_program(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_MOUSEMOVE => note(Seen::Mouse("move")),
        WM_LBUTTONDOWN => note(Seen::Mouse("left down")),
        WM_LBUTTONUP => note(Seen::Mouse("left up")),
        WM_RBUTTONDOWN => note(Seen::Mouse("right down")),
        WM_RBUTTONUP => note(Seen::Mouse("right up")),
        WM_CONTEXTMENU => {
            note(Seen::Mouse("menu"));
            return LRESULT(0);
        }
        WM_GESTURE => {
            let mut info = user32::GestureInfo {
                size: std::mem::size_of::<user32::GestureInfo>() as u32,
                ..Default::default()
            };
            if user32::GetGestureInfo(l, &mut info) != 0 {
                note(Seen::Gesture(info.id));
            }
        }
        WM_INPUT => {
            // Only what comes from a real mouse or keyboard names a device.
            let (mut header, mut size) = ([0u64; 3], 24u32);
            let data = header.as_mut_ptr().cast();
            if user32::GetRawInputData(l, 0x1000_0005, data, &mut size, 24) == 24 && header[1] != 0
            {
                SOMEBODY.store(true, Ordering::SeqCst);
            }
        }
        _ => {}
    }
    DefWindowProcW(window, message, w, l)
}

fn pointer() -> (POINT, bool) {
    let mut info = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    let _ = unsafe { GetCursorInfo(&mut info) };
    (info.ptScreenPos, info.flags == CURSOR_SHOWING)
}

/// What didn't come as it should: one run says all of it.
static WRONG: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn expect<T: PartialEq + std::fmt::Debug>(what: &str, got: T, wanted: T) {
    if got != wanted {
        let wrong = format!("{what}: {got:?}, not {wanted:?}");
        println!("WRONG {wrong}");
        WRONG
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(wrong);
    }
}

/// The iPad's side: the fingers on one window.
struct Fingertips<'a> {
    injector: &'a eternal_host::input::Injector,
    output: CaptureGeometry,
    session: u32,
    number: u32,
    fingers: Vec<Finger>,
}

impl Fingertips<'_> {
    fn put(&mut self, contact: u8, x: f64, y: f64) {
        let place = |v: f64| (v * 65_535.0) as u16;
        self.fingers.retain(|f| f.contact != contact);
        self.fingers.push(Finger {
            contact,
            phase: FingerPhase::Down,
            x_norm: place(x),
            y_norm: place(y),
            radius: 1200,
        });
    }
    fn lift(&mut self, contact: u8) {
        for finger in &mut self.fingers {
            if finger.contact == contact {
                finger.phase = FingerPhase::Lifted;
            }
        }
    }
    fn cancel(&mut self, contact: u8) {
        for finger in &mut self.fingers {
            if finger.contact == contact {
                finger.phase = FingerPhase::Cancelled;
            }
        }
    }
    fn say(&mut self) {
        self.number += 1;
        let message = Fingers {
            number: self.number,
            client_time_us: 0,
            fingers: self.fingers.clone(),
        };
        self.injector
            .fingers(self.session, message, self.output, false);
        self.fingers.retain(|f| f.phase == FingerPhase::Down);
    }
}

fn pause(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        assert!(!SOMEBODY.load(Ordering::SeqCst), "somebody uses the PC");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn count(seen: &[(Instant, Seen)], like: impl Fn(&Seen) -> bool) -> usize {
    seen.iter().filter(|(_, seen)| like(seen)).count()
}

fn lifted(seen: &Seen) -> bool {
    matches!(
        seen,
        Seen::Up {
            cancelled: false,
            ..
        }
    )
}

fn cancelled(seen: &Seen) -> bool {
    matches!(
        seen,
        Seen::Up {
            cancelled: true,
            ..
        } | Seen::LostCapture(_)
    )
}

fn drive(new: CaptureGeometry, old: CaptureGeometry) {
    // How long Windows keeps a finger nobody names again.
    let expires = unnamed(new);
    println!("a finger that is never named again: ended after {expires:?}");
    take();

    let thread = InputThread::default();
    let geometry = Arc::new(parking_lot::Mutex::new(Some(new)));
    let injector = thread.begin(Arc::clone(&geometry));
    assert_eq!(thread.touch(), Touch::Ready);
    let mut tips = Fingertips {
        injector: &injector,
        output: new,
        session: 1,
        number: 0,
        fingers: Vec::new(),
    };
    let at = |n: u8| {
        (
            0.08 + 0.09 * f64::from(n),
            0.3 + 0.4 * f64::from(n % 3) / 2.0,
        )
    };

    // The first one makes the device.
    let started = Instant::now();
    tips.put(100, 0.5, 0.5);
    tips.say();
    assert!(thread.wait_idle(Duration::from_secs(5)));
    println!("the first finger, with its device: {:?}", started.elapsed());
    tips.lift(100);
    tips.say();
    pause(200);
    println!("  {:?}, {:?}", kinds(&take()), thread.touch());

    // Windows may keep three fingers and more for its own gestures, above
    // all when they come down together: a program gets all of them or none.
    // Moving side by side would be such a gesture, so each only trembles.
    let tremble = |n: u8, step: u32| {
        if (u32::from(n) + step).is_multiple_of(2) {
            0.003
        } else {
            -0.003
        }
    };
    let mut contact = 0;
    for (many, step, apart) in [
        (2, 1, 60),
        (3, 1, 60),
        (4, 3, 60),
        (5, 2, 60),
        (10, 1, 60),
        (10, 3, 12),
        (10, 7, 2),
    ] {
        let first = contact;
        contact += many;
        for n in 0..many {
            let (x, y) = at(n);
            tips.put(first + n, x, y);
            tips.say();
            pause(apart);
        }
        for step in 0..20 {
            for n in 0..many {
                let (x, y) = at(n);
                tips.put(first + n, x + tremble(n, step), y);
            }
            tips.say();
            pause(8);
        }
        for n in 0..many {
            tips.lift(first + n * step % many);
            tips.say();
            pause(apart);
        }
        pause(150);
        let seen = take();
        let downs = count(&seen, |s| matches!(s, Seen::Down(_)));
        let (ups, lost) = (count(&seen, lifted), count(&seen, cancelled));
        println!(
            "{many} fingers {apart} ms apart, lifted in steps of {step}: {downs} down, {ups} up, {lost} cancelled, {} updates",
            count(&seen, |s| matches!(s, Seen::Update(_))),
        );
        let many = usize::from(many);
        let wanted = if downs == 0 && many > 2 { 0 } else { many };
        expect(
            "down, up, cancelled",
            (downs, ups, lost),
            (wanted, wanted, 0),
        );
    }

    // Ten fingers at 120 messages a second.
    for n in 0..10 {
        let (x, y) = at(n);
        tips.put(60 + n, x, y);
        tips.say();
        pause(60);
    }
    let came = count(&take(), |s| matches!(s, Seen::Down(_)));
    let started = Instant::now();
    let mut longest = Duration::ZERO;
    for step in 0..360u32 {
        for n in 0..10 {
            let (x, y) = at(n);
            tips.put(60 + n, x + tremble(n, step), y);
        }
        tips.say();
        let queued = Instant::now();
        assert!(thread.wait_idle(Duration::from_secs(5)));
        longest = longest.max(queued.elapsed());
        let next = started + Duration::from_micros(8_333) * (step + 1);
        while Instant::now() < next {
            pause(1);
        }
    }
    let took = started.elapsed();
    let seen = take();
    println!(
        "360 messages of ten fingers ({came} came) in {took:?}: {} updates, the longest took {longest:?}, {} cancelled",
        count(&seen, |s| matches!(s, Seen::Update(_))),
        count(&seen, cancelled),
    );
    expect("cancelled at 120 a second", count(&seen, cancelled), 0);
    for n in 0..10 {
        tips.lift(60 + n);
    }
    tips.say();
    pause(100);
    expect("lifted together", count(&take(), lifted), came);

    // A finger that rests, named every 100 ms.
    tips.put(110, 0.5, 0.5);
    for _ in 0..25 {
        tips.say();
        pause(100);
    }
    let rested = take();
    tips.lift(110);
    tips.say();
    pause(100);
    println!(
        "a finger resting 2.5 s: {} cancelled, then {} up",
        count(&rested, cancelled),
        count(&take(), lifted)
    );
    expect(
        "a resting finger ended",
        count(&rested, |s| cancelled(s) || lifted(s)),
        0,
    );

    // The way to the iPad is gone.
    tips.put(111, 0.5, 0.5);
    tips.say();
    let last = Instant::now();
    pause(900);
    let seen = take();
    let end = seen.iter().find(|(_, s)| cancelled(s));
    println!("  {:?}", kinds(&seen));
    println!("silence: cancelled after {:?}", end.map(|end| end.0 - last));
    expect(
        "silence cancels, lifts",
        (end.is_some(), count(&seen, lifted)),
        (true, 0),
    );
    tips.fingers.clear();
    tips.say();

    // The Pencil comes down beside a finger, and only then its end is heard.
    tips.put(120, 0.3, 0.5);
    tips.say();
    pause(60);
    take();
    let mut events = 0;
    let mut pencil = |phase, x: f64| {
        events += 1;
        let event = InputEvent {
            input_ver: 2,
            kind: KIND_PENCIL,
            phase,
            buttons: u8::from(phase != PHASE_ENDED),
            event_id: events,
            x_norm: (x * 65_535.0) as u16,
            y_norm: 40_000,
            pressure_x1000: 500,
            scroll_dx: 0,
            scroll_dy: 0,
            keycode: 0,
            modifiers: 0,
            client_time_us: u64::from(events) * 8_000,
            tilt_x: 0,
            tilt_y: 0,
            roll: None,
        };
        injector.relay(1, event, new, false);
        pause(8);
    };
    pencil(PHASE_BEGAN, 0.6);
    tips.cancel(120);
    tips.say();
    for step in 0..20 {
        pencil(PHASE_MOVED, 0.6 + 0.01 * f64::from(step));
    }
    pencil(PHASE_ENDED, 0.8);
    pause(200);
    let seen = take();
    println!("the Pencil beside a finger that ends: {:?}", kinds(&seen));
    expect(
        "the Pencil's down, up",
        (
            count(&seen, |s| matches!(s, Seen::Down(_))),
            count(&seen, lifted),
        ),
        (1, 1),
    );
    pause(1000);
    tips.put(121, 0.5, 0.5);
    tips.say();
    pause(60);
    tips.lift(121);
    tips.say();
    pause(200);
    expect("a tap after the Pencil", count(&take(), lifted), 1);

    tips.put(112, 0.5, 0.5);
    tips.say();
    pause(60);
    take();
    injector.reset();
    pause(60);
    let seen = take();
    println!("  {:?}", kinds(&seen));
    println!("the session's end: {} cancelled", count(&seen, cancelled));
    expect(
        "the end cancels, lifts",
        (count(&seen, cancelled) > 0, count(&seen, lifted)),
        (true, 0),
    );

    let parked = pointer().0;
    let mut tap = |contact| {
        tips.fingers.clear();
        tips.number += 1;
        tips.session = 3;
        tips.put(contact, 0.5, 0.5);
        tips.say();
        pause(60);
        let during = pointer();
        tips.lift(contact);
        tips.say();
        pause(400);
        (during, pointer())
    };
    println!(
        "newer program, a tap: pointer (shown): parked {parked:?}, down, after {:?}",
        tap(113)
    );
    take();

    // The older kind of program.
    *geometry.lock() = Some(old);
    tips.output = old;
    tips.session = 2;
    tips.fingers.clear();
    let parked = pointer().0;
    tips.put(70, 0.3, 0.3);
    tips.say();
    pause(60);
    let during = pointer();
    tips.lift(70);
    tips.say();
    pause(400);
    let after = pointer();
    println!("older program, a tap: {:?}", kinds(&take()));
    println!("  pointer (shown): parked {parked:?}, down {during:?}, after {after:?}");
    let _ = unsafe { SetCursorPos(parked.x, parked.y) };
    pause(200);
    println!("  put back: {:?}, heard {:?}", pointer(), kinds(&take()));
    tips.put(71, 0.6, 0.6);
    tips.say();
    pause(60);
    tips.lift(71);
    tips.say();
    pause(400);
    println!("  a tap after that: {:?}, {:?}", kinds(&take()), pointer());

    // Cancelled fingers must do nothing: one the iPad cancels, one it says
    // nothing more of, and one whose session ends.
    tips.put(73, 0.5, 0.5);
    tips.say();
    pause(60);
    tips.cancel(73);
    tips.say();
    pause(400);
    let by_the_ipad = kinds(&take());
    tips.put(74, 0.4, 0.5);
    tips.say();
    pause(1100);
    let by_silence = kinds(&take());
    tips.fingers.clear();
    tips.say();
    for (who, seen) in [("the iPad", by_the_ipad), ("silence", by_silence)] {
        println!("  cancelled by {who}: {seen:?}");
        let clicked = seen
            .iter()
            .any(|(seen, _)| matches!(seen, Seen::Mouse(what) if *what != "move"));
        expect("a cancelled finger clicks", clicked, false);
    }

    tips.put(72, 0.5, 0.5);
    for _ in 0..12 {
        tips.say();
        pause(100);
    }
    tips.lift(72);
    tips.say();
    pause(300);
    let held = take();
    println!("  held 1.2 s: {:?}", kinds(&held));

    for (what, wanted, spread, first) in [
        ("pinch", GESTURE_ZOOM, 0.012, 80),
        ("scroll", GESTURE_PAN, 0.0, 82),
    ] {
        for step in 0..30 {
            let step = f64::from(step);
            tips.put(first, 0.45 - spread * step, 0.3 + 0.01 * step);
            tips.put(first + 1, 0.55 + spread * step, 0.3 + 0.01 * step);
            tips.say();
            pause(10);
        }
        tips.lift(first);
        tips.lift(first + 1);
        tips.say();
        pause(300);
        let seen = take();
        println!("  {what}: {:?}", kinds(&seen));
        expect(
            what,
            count(&seen, |s| *s == Seen::Gesture(wanted)) > 0,
            true,
        );
    }
    drop(injector);
    assert!(thread.finish(Duration::from_secs(5)));
    let _ = unsafe { SetCursorPos(parked.x, parked.y) };
}

/// Each kind once, in the order it first came, with how often.
fn kinds(seen: &[(Instant, Seen)]) -> Vec<(Seen, usize)> {
    let mut kinds: Vec<(Seen, usize)> = Vec::new();
    for (_, seen) in seen {
        match kinds.iter_mut().find(|(kind, _)| kind == seen) {
            Some((_, count)) => *count += 1,
            None => kinds.push((*seen, 1)),
        }
    }
    kinds
}

fn unnamed(output: CaptureGeometry) -> Option<(Duration, Seen)> {
    let screen = virtual_screen();
    let (x, y) = middle(output);
    let touch = POINTER_TOUCH_INFO {
        pointerInfo: POINTER_INFO {
            pointerType: PT_TOUCH,
            pointerFlags: POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            ptPixelLocation: POINT {
                x: x - screen.left,
                y: y - screen.top,
            },
            ..Default::default()
        },
        ..Default::default()
    };
    let info = POINTER_TYPE_INFO {
        r#type: PT_TOUCH,
        Anonymous: POINTER_TYPE_INFO_0 { touchInfo: touch },
    };
    let device = unsafe { CreateSyntheticPointerDevice(PT_TOUCH, 10, POINTER_FEEDBACK_DEFAULT) }
        .expect("a touch device");
    unsafe { InjectSyntheticPointerInput(device, &[info]) }.expect("a finger down");
    let started = Instant::now();
    let mut end = None;
    while end.is_none() && started.elapsed() < Duration::from_secs(4) {
        pause(5);
        end = take()
            .iter()
            .find(|(_, seen)| cancelled(seen) || lifted(seen))
            .map(|(at, seen)| (*at - started, *seen));
    }
    unsafe { DestroySyntheticPointerDevice(device) };
    end
}

fn middle(place: CaptureGeometry) -> (i32, i32) {
    (
        place.left + place.width as i32 / 2,
        place.top + place.height as i32 / 2,
    )
}

fn displays() -> Vec<CaptureGeometry> {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, area: *mut RECT, to: LPARAM) -> BOOL {
        let area = &*area;
        (*(to.0 as *mut Vec<CaptureGeometry>)).push(CaptureGeometry {
            left: area.left,
            top: area.top,
            width: (area.right - area.left) as u32,
            height: (area.bottom - area.top) as u32,
        });
        true.into()
    }
    let mut displays: Vec<CaptureGeometry> = Vec::new();
    let to = LPARAM(std::ptr::from_mut(&mut displays) as isize);
    assert!(unsafe { EnumDisplayMonitors(None, None, Some(add), to) }.as_bool());
    displays
}

/// A display, and a corner of it as parts of its width and height.
type Corner = (CaptureGeometry, f64, f64);

fn corners() -> Vec<Corner> {
    let all = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
    displays()
        .into_iter()
        .flat_map(|display| all.map(|(x, y)| (display, x, y)))
        .collect()
}

/// Where a window of the test covers a corner.
fn covers((display, x, y): Corner) -> CaptureGeometry {
    let size = 200;
    CaptureGeometry {
        left: display.left + (f64::from(display.width - size) * x) as i32,
        top: display.top + (f64::from(display.height - size) * y) as i32,
        width: size,
        height: size,
    }
}

/// A tap on the last pixel of each corner, where what the finger covers goes
/// past the desktop or on to the next display.
fn tap_corners() {
    println!("desktop {:?}", virtual_screen());
    let thread = InputThread::default();
    let injector = thread.begin(Default::default());
    for (n, corner) in corners().into_iter().enumerate() {
        let (display, right, bottom) = corner;
        let mut tips = Fingertips {
            injector: &injector,
            output: display,
            session: 1,
            number: 2 * n as u32,
            fingers: Vec::new(),
        };
        tips.put(n as u8, right, bottom);
        tips.say();
        pause(60);
        tips.lift(n as u8);
        tips.say();
        pause(150);
        let seen = take();
        println!(
            "corner {right}, {bottom} of {display:?}: {:?}",
            kinds(&seen)
        );
        let downs = count(&seen, |s| matches!(s, Seen::Down(_)));
        expect(
            "a tap in a corner: down, up",
            (downs, count(&seen, lifted)),
            (1, 1),
        );
    }
    drop(injector);
    assert!(thread.finish(Duration::from_secs(5)));
}

/// Shows a window of the test at each place while `drive` runs.
fn on_windows(places: Vec<(PCWSTR, CaptureGeometry)>, drive: impl FnOnce() + Send + 'static) {
    let windows: Vec<_> = places
        .iter()
        .map(|(name, place)| unsafe {
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0),
                *name,
                w!("Touch test, closes by itself"),
                WS_POPUP,
                place.left,
                place.top,
                place.width as i32,
                place.height as i32,
                None,
                None,
                GetModuleHandleW(None).unwrap(),
                None,
            )
            .unwrap();
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            window
        })
        .collect();
    // A real mouse (page 1, usage 2) or keyboard (6), also in the background.
    let devices = [2, 6].map(|usage| user32::RawDevice {
        page: 1,
        usage,
        flags: 0x100,
        target: windows[0],
    });
    let size = std::mem::size_of::<user32::RawDevice>() as u32;
    assert_ne!(
        unsafe { user32::RegisterRawInputDevices(devices.as_ptr(), 2, size) },
        0
    );
    // Nobody else's window may get a finger.
    let ours = windows.iter().zip(&places).all(|(window, (_, place))| {
        let ((x, y), right) = (middle(*place), place.left + place.width as i32 - 1);
        let bottom = place.top + place.height as i32 - 1;
        [(x, y), (place.left, place.top), (right, place.top)]
            .into_iter()
            .chain([(place.left, bottom), (right, bottom)])
            .all(|(x, y)| unsafe { WindowFromPoint(POINT { x, y }) } == *window)
    });
    let driver = std::thread::spawn(move || {
        assert!(ours, "something covers a window of the test");
        pause(400);
        drive();
    });
    let mut message = MSG::default();
    while !driver.is_finished() {
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    for window in windows {
        let _ = unsafe { DestroyWindow(window) };
    }
    take();
    if let Err(panic) = driver.join() {
        std::panic::resume_unwind(panic);
    }
}

/// The Pencil on a tablet, straight into Windows.
struct Pencil {
    relay: InputRelay,
    events: u32,
}

impl Pencil {
    /// How long Windows took it, and when the window heard of it.
    fn says(&mut self, phase: u8, buttons: u8, x: f64, output: CaptureGeometry) -> [Duration; 2] {
        self.events += 1;
        let event = InputEvent {
            input_ver: 1,
            kind: KIND_PENCIL,
            phase,
            buttons,
            event_id: self.events,
            x_norm: (x * 65_535.0) as u16,
            y_norm: 32_768,
            pressure_x1000: u16::from(buttons) * 500,
            scroll_dx: 0,
            scroll_dy: 0,
            keycode: 0,
            modifiers: 0,
            client_time_us: u64::from(self.events) * 4_000,
            tilt_x: 0,
            tilt_y: 0,
            roll: None,
        };
        take();
        let started = Instant::now();
        self.relay.relay(1, &event, output);
        let taken = started.elapsed();
        while started.elapsed() < Duration::from_millis(50) {
            if let Some((at, _)) = take().first() {
                return [taken, *at - started];
            }
            std::thread::sleep(Duration::from_micros(100));
        }
        [taken, Duration::MAX]
    }
}

fn ring() -> Option<HWND> {
    unsafe { FindWindowW(w!("EternalMonitor.PenRing"), None) }
        .ok()
        .filter(|ring| unsafe { IsWindowVisible(*ring) }.as_bool())
}

fn area(window: HWND) -> RECT {
    let mut area = RECT::default();
    unsafe { GetWindowRect(window, &mut area) }.unwrap();
    area
}

/// The ring is where the pen is on every monitor and takes nothing. Then
/// what it costs: the same strokes in turns without it and with it.
fn drive_ring(places: Vec<CaptureGeometry>) {
    let mut pencil = Pencil {
        relay: InputRelay::default(),
        events: 0,
    };
    pencil.relay.mark_pen(true);
    for place in &places {
        pencil.says(PHASE_MOVED, 0, 0.5, *place);
        pause(100);
        let window = ring().expect("a ring where the pen hovers");
        let RECT {
            left,
            top,
            right,
            bottom,
        } = area(window);
        let (x, y) = middle(*place);
        let off = ((left + right) / 2 - x)
            .abs()
            .max(((top + bottom) / 2 - y).abs());
        println!("{place:?}: a ring window {} px wide", right - left);
        expect("the ring is around the pen", off <= 1, true);
        // On the line, where the ring isn't clear.
        let on_line = (left..x).all(|x| unsafe { WindowFromPoint(POINT { x, y }) } != window);
        expect("the ring lets everything through", on_line, true);
        let mut affinity = 0;
        let _ = unsafe { GetWindowDisplayAffinity(window, &mut affinity) };
        expect("left out of recordings", affinity, 0x11);
    }
    for (what, buttons) in [("hovers", 0), ("draws", 1)] {
        for round in 0..6 {
            let on = round % 2 == 1;
            pencil.relay.mark_pen(on);
            pencil.says(PHASE_MOVED, 0, 0.1, places[0]);
            if buttons == 1 {
                pencil.says(PHASE_BEGAN, 1, 0.1, places[0]);
            }
            pause(300);
            let clock = || {
                let now = std::time::SystemTime::now();
                let since = now.duration_since(std::time::UNIX_EPOCH).unwrap();
                since.as_millis()
            };
            let (from, started) = (clock(), Instant::now());
            let mut took = [Vec::new(), Vec::new()];
            while started.elapsed() < Duration::from_secs(6) {
                let next = Instant::now() + Duration::from_micros(4_167);
                let x = 0.5 - 0.4 * (started.elapsed().as_secs_f64() * 2.0).cos();
                let phase = PHASE_MOVED;
                for (all, one) in took
                    .iter_mut()
                    .zip(pencil.says(phase, buttons, x, places[0]))
                {
                    all.push(one);
                }
                assert!(!SOMEBODY.load(Ordering::SeqCst), "somebody uses the PC");
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
            let [taken, heard] = took.map(|mut all| {
                all.sort();
                [50, 95, 99].map(|part| all[(all.len() - 1) * part / 100])
            });
            println!(
                "{what}, ring {on}, {from} to {}: Windows took it in {taken:?}, the window heard after {heard:?}",
                clock()
            );
            if buttons == 1 {
                pencil.says(PHASE_ENDED, 0, 0.5, places[0]);
            }
        }
    }
    pencil.relay.mark_pen(true);
    pencil.says(PHASE_MOVED, 0, 0.5, places[0]);
    pause(100);
    expect("a ring again", ring().is_some(), true);
    pencil.relay.reset();
    pause(100);
    expect("no ring without the pen", ring().is_none(), true);
}

#[test]
#[ignore = "touches the screen of a signed-in session"]
fn the_ring_around_the_pencil_takes_nothing() {
    let cursor = prepared();
    let class = WNDCLASSW {
        lpfnWndProc: Some(still_program),
        hInstance: unsafe { GetModuleHandleW(None) }.unwrap().into(),
        hbrBackground: HBRUSH(unsafe { GetStockObject(WHITE_BRUSH) }.0),
        lpszClassName: w!("EternalPenStill"),
        ..Default::default()
    };
    assert_ne!(unsafe { RegisterClassW(&class) }, 0);
    let in_front = unsafe { GetForegroundWindow() };
    let places: Vec<_> = displays()
        .into_iter()
        .map(|display| CaptureGeometry {
            left: middle(display).0 - 300,
            top: middle(display).1 - 200,
            width: 600,
            height: 400,
        })
        .collect();
    let windows = places.iter().map(|place| (w!("EternalPenStill"), *place));
    let windows = windows.collect();
    let run = std::panic::catch_unwind(|| on_windows(windows, move || drive_ring(places)));
    finished(cursor, in_front, run);
}

/// Ends where somebody uses the PC. Where the pointer was.
fn prepared() -> POINT {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("warn,eternal_host::input=info")
        .with_ansi(false)
        .try_init();
    become_per_monitor_dpi_aware();
    let mut last = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        ..Default::default()
    };
    assert!(unsafe { GetLastInputInfo(&mut last) }.as_bool());
    let idle = unsafe { GetTickCount() }.wrapping_sub(last.dwTime);
    println!("nobody used the PC for {} s", idle / 1000);
    assert!(idle > 120_000, "somebody used the PC a moment ago");
    let mut cursor = POINT::default();
    let _ = unsafe { GetCursorPos(&mut cursor) };
    cursor
}

/// Puts the pointer back and says all that was wrong.
fn finished(cursor: POINT, in_front: HWND, run: std::thread::Result<()>) {
    let _ = unsafe { SetCursorPos(cursor.x, cursor.y) };
    if let Err(panic) = run {
        std::panic::resume_unwind(panic);
    }
    expect(
        "the program in front stays",
        unsafe { GetForegroundWindow() } == in_front,
        true,
    );
    let wrong = WRONG.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
#[ignore = "touches the screen of a signed-in session"]
fn fingers_reach_both_kinds_of_programs() {
    let cursor = prepared();
    let (new, old) = (w!("EternalTouchNew"), w!("EternalTouchOld"));
    for (name, procedure) in [
        (
            new,
            new_program as unsafe extern "system" fn(_, _, _, _) -> _,
        ),
        (old, old_program),
    ] {
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: unsafe { GetModuleHandleW(None) }.unwrap().into(),
            hbrBackground: HBRUSH(unsafe { GetStockObject(WHITE_BRUSH) }.0),
            lpszClassName: name,
            ..Default::default()
        };
        assert_ne!(unsafe { RegisterClassW(&class) }, 0);
    }
    let in_front = unsafe { GetForegroundWindow() };
    let [left, right] = [120, 620].map(|left| CaptureGeometry {
        left,
        top: 120,
        width: 480,
        height: 420,
    });
    let run = std::panic::catch_unwind(|| {
        on_windows(vec![(new, left), (old, right)], move || drive(left, right));
        let places = corners().into_iter().map(|corner| (new, covers(corner)));
        on_windows(places.collect(), tap_corners);
    });
    finished(cursor, in_front, run);
}
