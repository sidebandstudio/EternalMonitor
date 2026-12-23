//! Fingers through the host's own input thread into two small windows of this
//! test: one takes pointer messages, as newer programs do, and one leaves
//! them to Windows, which makes mouse messages and gestures of them. It needs
//! a signed-in session that nobody uses, so it only runs when asked for:
//!
//!     cargo test -p eternal-host --test windows_touch -- --ignored --nocapture
//!
//! It touches nothing but its own windows, which never take the focus, puts
//! the mouse pointer back, and ends as soon as someone uses the mouse or
//! keyboard.
#![cfg(windows)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eternal_host::input::windows_inject::{become_per_monitor_dpi_aware, virtual_screen};
use eternal_host::input::{CaptureGeometry, InputThread, Touch};
use eternal_wire::v2::control::{Finger, FingerPhase, Fingers};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    Ellipse, GetDC, GetStockObject, ReleaseDC, HBRUSH, WHITE_BRUSH,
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
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorInfo, GetCursorPos,
    GetForegroundWindow, GetWindowRect, PeekMessageW, RegisterClassW, SetCursorPos, ShowWindow,
    WindowFromPoint, CURSORINFO, CURSOR_SHOWING, MSG, PM_REMOVE, PT_TOUCH, SW_SHOWNOACTIVATE,
    WINDOW_EX_STYLE, WM_CONTEXTMENU, WM_GESTURE, WM_INPUT, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERUP, WM_POINTERUPDATE,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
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
    let touch = POINTER_TOUCH_INFO {
        pointerInfo: POINTER_INFO {
            pointerType: PT_TOUCH,
            pointerFlags: POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
            ptPixelLocation: POINT {
                x: output.left + output.width as i32 / 2 - screen.left,
                y: output.top + output.height as i32 / 2 - screen.top,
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

#[test]
#[ignore = "touches the screen of a signed-in session"]
fn fingers_reach_both_kinds_of_programs() {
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

    let (width, height) = (480, 420);
    let geometry = move |left| CaptureGeometry {
        left,
        top: 120,
        width: width as u32,
        height: height as u32,
    };
    let windows = unsafe {
        let instance = GetModuleHandleW(None).unwrap();
        for (name, procedure) in [
            (
                w!("EternalTouchNew"),
                new_program as unsafe extern "system" fn(_, _, _, _) -> _,
            ),
            (w!("EternalTouchOld"), old_program),
        ] {
            let class = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance.into(),
                hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
                lpszClassName: name,
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
        }
        [(w!("EternalTouchNew"), 120), (w!("EternalTouchOld"), 620)].map(|(name, left)| {
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(WS_EX_TOPMOST.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0),
                name,
                w!("Touch test, closes by itself"),
                WS_POPUP,
                left,
                120,
                width,
                height,
                None,
                None,
                instance,
                None,
            )
            .unwrap();
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            window
        })
    };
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

    for window in windows {
        let middle = unsafe {
            let mut area = Default::default();
            let _ = GetWindowRect(window, &mut area);
            POINT {
                x: (area.left + area.right) / 2,
                y: (area.top + area.bottom) / 2,
            }
        };
        let there = unsafe { WindowFromPoint(middle) };
        println!("window at {middle:?} is ours: {}", there == window);
    }
    let driver = std::thread::spawn(move || {
        pause(400);
        drive(geometry(120), geometry(620));
    });
    let in_front = unsafe { GetForegroundWindow() };
    let mut message = MSG::default();
    while !driver.is_finished() {
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    unsafe {
        for window in windows {
            let _ = DestroyWindow(window);
        }
        let _ = SetCursorPos(cursor.x, cursor.y);
    }
    driver.join().unwrap();
    expect(
        "the program in front stays",
        unsafe { GetForegroundWindow() } == in_front,
        true,
    );
    let wrong = WRONG.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(wrong.is_empty(), "{wrong:#?}");
}
