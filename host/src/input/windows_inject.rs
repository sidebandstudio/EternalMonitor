//! Windows mouse/keyboard and native Windows Ink pen injection.

use std::sync::{Mutex, PoisonError};

use tracing::{debug, warn};
use windows::Win32::Foundation::{BOOL, ERROR_NOT_READY, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::UI::Controls::{
    CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE,
    POINTER_FEEDBACK_NONE, POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, GetAwarenessFromDpiAwarenessContext,
    GetThreadDpiAwarenessContext, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_PER_MONITOR_AWARE,
    DPI_AWARENESS_SYSTEM_AWARE, DPI_AWARENESS_UNAWARE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY,
};
use windows::Win32::UI::Input::Pointer::{
    InjectSyntheticPointerInput, POINTER_FLAGS, POINTER_FLAG_CANCELED, POINTER_FLAG_DOWN,
    POINTER_FLAG_FIRSTBUTTON, POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_PRIMARY,
    POINTER_FLAG_UP, POINTER_FLAG_UPDATE, POINTER_INFO, POINTER_PEN_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowTextW,
    GetWindowThreadProcessId, PEN_MASK_PRESSURE, PEN_MASK_TILT_X, PEN_MASK_TILT_Y, PT_PEN,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use super::pen_contact::{
    pointer_flag, NotReadyRetry, Outcome, PointerFrame, PointerKind, RefusalLog,
};
use super::pen_device::PenApi;
use super::{CaptureGeometry, Injection, Monitors, PenSample, VirtualScreen};

// Frames are built, and tested, without the SDK.
const _: () = {
    assert!(POINTER_FLAG_INRANGE.0 == pointer_flag::INRANGE);
    assert!(POINTER_FLAG_INCONTACT.0 == pointer_flag::INCONTACT);
    assert!(POINTER_FLAG_FIRSTBUTTON.0 == pointer_flag::FIRSTBUTTON);
    assert!(POINTER_FLAG_PRIMARY.0 == pointer_flag::PRIMARY);
    assert!(POINTER_FLAG_CANCELED.0 == pointer_flag::CANCELED);
    assert!(POINTER_FLAG_DOWN.0 == pointer_flag::DOWN);
    assert!(POINTER_FLAG_UPDATE.0 == pointer_flag::UPDATE);
    assert!(POINTER_FLAG_UP.0 == pointer_flag::UP);
};

/// The Win32 calls behind the native pen device.
#[derive(Debug, Default)]
pub(crate) struct Win32Pen {
    /// Refusals by error code, so a repeated one logs at its 1st, 10th,
    /// 100th... time.
    warned: RefusalLog<windows::core::HRESULT>,
    retry: NotReadyRetry,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Win32Handle(pub(super) HSYNTHETICPOINTERDEVICE);

// This is a process-owned User32 handle, not a pointer we dereference. Tokio
// may move the relay between threads; &mut self serializes every API call.
unsafe impl Send for Win32Handle {}

impl PenApi for Win32Pen {
    type Handle = Win32Handle;
    type Error = windows::core::Error;

    fn create(&mut self) -> Result<Win32Handle, windows::core::Error> {
        unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE) }.map(Win32Handle)
    }

    fn destroy(&mut self, handle: Win32Handle) {
        unsafe { DestroySyntheticPointerDevice(handle.0) };
    }

    fn screen(&self) -> VirtualScreen {
        virtual_screen()
    }

    fn now(&self) -> std::time::Instant {
        std::time::Instant::now()
    }

    fn inject(
        &mut self,
        handle: Win32Handle,
        frame: PenSample,
        from: PointerKind,
        screen: VirtualScreen,
        output: Option<CaptureGeometry>,
    ) -> Outcome {
        let context = FrameContext { screen, output };
        inject_frame(
            handle.0,
            frame,
            from,
            context,
            &mut self.warned,
            &mut self.retry,
        )
    }

    fn send_mouse(&mut self, injections: &[Injection]) -> usize {
        let mut inputs = Vec::with_capacity(injections.len());
        for &injection in injections {
            push_input(&mut inputs, injection);
        }
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) } as usize;
        if sent == inputs.len() {
            super::log_injections(injections);
        } else {
            // UIPI or a desktop switch; PenDevice tries a refused release again.
            debug!(
                sent,
                requested = inputs.len(),
                "SendInput inserted fewer pen fallback events than requested"
            );
        }
        sent
    }

    fn owe_release(&mut self, at: (i32, i32)) {
        *OWED_RELEASE.lock().unwrap_or_else(PoisonError::into_inner) = Some(at);
    }

    fn take_owed_release(&mut self) -> Option<(i32, i32)> {
        OWED_RELEASE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// A fallback release the last pen device still owed when its pipeline
/// stopped: Windows holds the left button until the next device sends it.
static OWED_RELEASE: Mutex<Option<(i32, i32)>> = Mutex::new(None);

pub(crate) type PenDevice = super::pen_device::PenDevice<Win32Pen>;

impl Default for PenDevice {
    fn default() -> Self {
        Self::new(Win32Pen::default())
    }
}

/// Where a frame was aimed, for the first warning of each error.
#[derive(Clone, Copy)]
struct FrameContext {
    screen: VirtualScreen,
    output: Option<CaptureGeometry>,
}

fn inject_frame(
    handle: HSYNTHETICPOINTERDEVICE,
    frame: PenSample,
    from: PointerKind,
    context: FrameContext,
    warned: &mut RefusalLog<windows::core::HRESULT>,
    retry: &mut NotReadyRetry,
) -> Outcome {
    let screen = context.screen;
    let pointer = PointerFrame::new(frame, screen);
    let (x, y) = pointer.location;
    let info = POINTER_TYPE_INFO {
        r#type: PT_PEN,
        Anonymous: POINTER_TYPE_INFO_0 {
            penInfo: POINTER_PEN_INFO {
                pointerInfo: POINTER_INFO {
                    pointerType: PT_PEN,
                    pointerId: 1,
                    pointerFlags: POINTER_FLAGS(pointer.flags),
                    ptPixelLocation: POINT { x, y },
                    ..Default::default()
                },
                penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
                pressure: pointer.pressure,
                tiltX: pointer.tilt_x,
                tiltY: pointer.tilt_y,
                ..Default::default()
            },
        },
    };
    // Past the retry window, PenContact keeps the frame for the next tick.
    let not_ready = windows::core::HRESULT::from_win32(ERROR_NOT_READY.0);
    let result = retry.call(
        || unsafe { InjectSyntheticPointerInput(handle, &[info]) },
        |error| error.code() == not_ready,
    );
    let error = match result {
        Ok(()) => {
            super::log_injections(&[Injection::Pen(frame)]);
            return Outcome::Injected;
        }
        Err(error) => error,
    };
    let count = warned.note(error.code());
    if count == Some(1) {
        // E_ACCESSDENIED: the secure desktop or an elevated window has focus;
        // SendInput is blocked there too, so there is no useful fallback.
        // Other codes point at the frame, its starting state or the geometry.
        let output = context.output.unwrap_or(CaptureGeometry {
            left: 0,
            top: 0,
            width: 0,
            height: 0,
        });
        warn!(
            %error,
            phase = ?frame.phase,
            from = ?from,
            pressure = frame.pressure,
            desktop_x = frame.x,
            desktop_y = frame.y,
            location_x = x,
            location_y = y,
            virtual_left = screen.left,
            virtual_top = screen.top,
            virtual_width = screen.width,
            virtual_height = screen.height,
            output_left = output.left,
            output_top = output.top,
            output_width = output.width,
            output_height = output.height,
            dpi_awareness = dpi_awareness(),
            "Windows rejected native pen input"
        );
    } else if let Some(count) = count {
        // Later refusals say how often, without the frame.
        warn!(
            %error,
            hresult = format_args!("{:#010x}", error.code().0),
            count,
            "Windows keeps rejecting native pen input"
        );
    }
    if error.code() == not_ready {
        Outcome::NotReady
    } else {
        Outcome::Rejected
    }
}

/// The Windows virtual screen (all monitors' bounding box) for absolute
/// pointer mapping. Queried per batch — display topology can change under us.
pub fn virtual_screen() -> VirtualScreen {
    unsafe {
        VirtualScreen {
            left: GetSystemMetrics(SM_XVIRTUALSCREEN),
            top: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as u32,
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as u32,
        }
    }
}

/// [`super::monitors`], from the window manager's own list.
pub(super) fn monitors() -> Monitors {
    unsafe extern "system" fn add(
        monitor: HMONITOR,
        _: HDC,
        rect: *mut RECT,
        list: LPARAM,
    ) -> BOOL {
        // SAFETY: Windows passes a valid rectangle, and `list` is the
        // `Monitors` below, which outlives this synchronous enumeration.
        let (rect, list) = unsafe { (*rect, &mut *(list.0 as *mut Monitors)) };
        list.0.push((
            monitor.0 as isize,
            [rect.left, rect.top, rect.right, rect.bottom],
        ));
        true.into()
    }
    let mut list = Monitors::default();
    // A failed call leaves the list short, which reads as a change: input
    // pauses until the next listing agrees.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(add),
            LPARAM(std::ptr::from_mut(&mut list) as isize),
        )
    };
    list
}

fn keyboard_input(scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse_input(
    flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
    dx: i32,
    dy: i32,
    data: i32,
) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// The injecting thread's DPI awareness. Anything other than per-monitor
/// means Windows rescales the coordinates we pass.
pub fn dpi_awareness() -> &'static str {
    unsafe {
        let context = GetThreadDpiAwarenessContext();
        if AreDpiAwarenessContextsEqual(context, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            .as_bool()
        {
            return "per_monitor_v2";
        }
        match GetAwarenessFromDpiAwarenessContext(context) {
            DPI_AWARENESS_PER_MONITOR_AWARE => "per_monitor",
            DPI_AWARENESS_SYSTEM_AWARE => "system",
            DPI_AWARENESS_UNAWARE => "unaware",
            _ => "unknown",
        }
    }
}

/// Desktop duplication, monitor rects, the virtual screen and every injected
/// coordinate must share one physical pixel space. Call before any window,
/// DXGI factory or GUI exists; a manifest or an earlier call wins otherwise.
pub fn become_per_monitor_dpi_aware() {
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Return the prefix that landed. A Unicode character consumes two native
/// inputs. Retrying just the suffix avoids typing it twice.
fn send(batch: &[Injection]) -> usize {
    if batch.is_empty() {
        return 0;
    }
    let mut inputs = Vec::with_capacity(batch.len() * 2);
    for &injection in batch {
        push_input(&mut inputs, injection);
    }
    let mut keyboard = batch
        .iter()
        .any(|item| {
            matches!(
                item,
                Injection::KeyDown { .. } | Injection::KeyUp { .. } | Injection::Unicode(_)
            )
        })
        .then(|| super::send_input::KEYBOARD.lock());
    let sent = super::send_input::submit(&inputs, |rest| unsafe {
        SendInput(rest, std::mem::size_of::<INPUT>() as i32) as usize
    });
    if sent == inputs.len() {
        if let Some(mut keyboard) = keyboard.take() {
            keyboard.record(batch);
        }
        super::log_injections(batch);
        return batch.len();
    }
    debug!(
        sent,
        requested = inputs.len(),
        "SendInput injected fewer events than requested"
    );
    let mut remaining = sent;
    let complete = batch
        .iter()
        .take_while(|event| {
            let count = if matches!(event, Injection::Unicode(_)) {
                2
            } else {
                1
            };
            if remaining < count {
                return false;
            }
            remaining -= count;
            true
        })
        .count();
    if let Some(mut keyboard) = keyboard {
        keyboard.record(&batch[..complete]);
    }
    complete
}

/// Execute a resolved injection batch. Flush keyboard releases first when a
/// session ends. A pen has its own queue and release handling.
pub(crate) fn inject(
    injections: &[Injection],
    pen: &mut PenDevice,
    output: Option<CaptureGeometry>,
) -> usize {
    if !probe_guard_allows(injections) {
        warn!("Input probe guard rejected an injection batch");
        return 0;
    }
    let mut start = 0;
    for (i, injection) in injections.iter().enumerate() {
        if let Injection::Pen(sample) = injection {
            let sent = send(&injections[start..i]);
            if start + sent != i {
                return start + sent;
            }
            pen.deliver(*sample, virtual_screen(), output, std::time::Instant::now());
            start = i + 1;
        }
    }
    start + send(&injections[start..])
}

pub(super) fn push_input(inputs: &mut Vec<INPUT>, injection: Injection) {
    let input = match injection {
        Injection::Pen(_) => unreachable!("pen samples go through PenDevice::deliver"),
        Injection::Touch(_) => unreachable!("fingers go through TouchDevice::fingers"),
        Injection::KeyDown { scan, extended } | Injection::KeyUp { scan, extended } => {
            let mut flags = KEYEVENTF_SCANCODE;
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if matches!(injection, Injection::KeyUp { .. }) {
                flags |= KEYEVENTF_KEYUP;
            }
            keyboard_input(scan, flags)
        }
        Injection::Unicode(unit) => {
            inputs.push(keyboard_input(unit, KEYEVENTF_UNICODE));
            keyboard_input(unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)
        }
        Injection::MoveAbs { x, y } => mouse_input(
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            i32::from(x),
            i32::from(y),
            0,
        ),
        // Without MOUSEEVENTF_MOVE Windows ignores the position and presses
        // wherever the cursor is: a fallback press retried after SendInput
        // inserted only its move would follow the physical mouse.
        Injection::LeftDown { x, y } => mouse_input(
            MOUSEEVENTF_MOVE
                | MOUSEEVENTF_LEFTDOWN
                | MOUSEEVENTF_ABSOLUTE
                | MOUSEEVENTF_VIRTUALDESK,
            i32::from(x),
            i32::from(y),
            0,
        ),
        Injection::LeftUp { x, y } => mouse_input(
            MOUSEEVENTF_LEFTUP | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            i32::from(x),
            i32::from(y),
            0,
        ),
        Injection::RightDown { x, y } => mouse_input(
            MOUSEEVENTF_RIGHTDOWN | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            i32::from(x),
            i32::from(y),
            0,
        ),
        Injection::RightUp { x, y } => mouse_input(
            MOUSEEVENTF_RIGHTUP | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            i32::from(x),
            i32::from(y),
            0,
        ),
        Injection::Wheel { delta } => mouse_input(MOUSEEVENTF_WHEEL, 0, 0, delta),
        Injection::MiddleDown { x, y } => mouse_input(
            MOUSEEVENTF_MIDDLEDOWN | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            i32::from(x),
            i32::from(y),
            0,
        ),
        Injection::MiddleUp { x, y } => mouse_input(
            MOUSEEVENTF_MIDDLEUP | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            i32::from(x),
            i32::from(y),
            0,
        ),
        Injection::HWheel { delta } => mouse_input(MOUSEEVENTF_HWHEEL, 0, 0, delta),
    };
    inputs.push(input);
}

pub(super) fn probe_guard_allows(injections: &[Injection]) -> bool {
    // An absent variable leaves the normal product input path unchanged. A
    // malformed value fails closed, as does focus moving away from the probe.
    let Ok(value) = std::env::var("ETERNAL_INPUT_WINDOW_PID") else {
        return true;
    };
    let expected_pid = value.parse::<u32>().unwrap_or(0);
    unsafe {
        let window = GetForegroundWindow();
        let mut foreground_pid = 0;
        GetWindowThreadProcessId(window, Some(&mut foreground_pid));
        let mut title = [0u16; 128];
        let length = GetWindowTextW(window, &mut title).max(0) as usize;
        if String::from_utf16_lossy(&title[..length]) != "EternalMonitor input probe" {
            return false;
        }
        let mut rect = RECT::default();
        let mut origin = POINT::default();
        let mut cursor = POINT::default();
        if GetClientRect(window, &mut rect).is_err()
            || !ClientToScreen(window, &mut origin).as_bool()
            || GetCursorPos(&mut cursor).is_err()
        {
            return false;
        }
        super::probe_guard::permits(
            expected_pid,
            foreground_pid,
            super::CaptureGeometry {
                left: origin.x,
                top: origin.y,
                width: (rect.right - rect.left).max(0) as u32,
                height: (rect.bottom - rect.top).max(0) as u32,
            },
            virtual_screen(),
            (cursor.x, cursor.y),
            injections,
        )
    }
}
