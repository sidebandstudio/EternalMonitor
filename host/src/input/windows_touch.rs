//! The Win32 calls behind the touchscreen.

use std::time::{Duration, Instant};

use tracing::warn;
use windows::Win32::Foundation::{ERROR_NOT_READY, POINT, RECT};
use windows::Win32::UI::Controls::{
    CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, POINTER_FEEDBACK_DEFAULT,
    POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::Input::Pointer::{
    InjectSyntheticPointerInput, POINTER_FLAGS, POINTER_INFO, POINTER_TOUCH_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::{PT_TOUCH, TOUCH_MASK_CONTACTAREA};

use eternal_wire::v2::control::MAX_FINGERS_DOWN;

use super::pen_contact::{pointer_flag, NotReadyRetry, RefusalLog};
use super::touch::{Taken, TouchApi};
use super::windows_inject::{self, Win32Handle};
use super::{desktop_pixel_to_pointer_location, Injection, TouchContact, TouchPhase};

/// Windows refuses frames that come much faster than one every 100 µs, a
/// dozen or so in a row (`pen_contact::FRAME_SPACING`). Fingers need four at
/// most at a time, so waiting here costs the input thread under 1 ms, and
/// only where a finger comes down or lifts.
const FRAME_SPACING: Duration = Duration::from_micros(250);

#[derive(Debug, Default)]
pub(super) struct Win32Touch {
    warned: RefusalLog<windows::core::HRESULT>,
    retry: NotReadyRetry,
    last: Option<Instant>,
}

impl TouchApi for Win32Touch {
    type Handle = Win32Handle;
    type Error = windows::core::Error;

    fn create(&mut self) -> Result<Win32Handle, windows::core::Error> {
        unsafe {
            CreateSyntheticPointerDevice(
                PT_TOUCH,
                MAX_FINGERS_DOWN as u32,
                POINTER_FEEDBACK_DEFAULT,
            )
        }
        .map(Win32Handle)
    }

    fn destroy(&mut self, handle: Win32Handle) {
        unsafe { DestroySyntheticPointerDevice(handle.0) };
    }

    fn inject(&mut self, handle: Win32Handle, frame: &[TouchContact]) -> Taken {
        let shown: Vec<_> = frame.iter().copied().map(Injection::Touch).collect();
        if !windows_inject::probe_guard_allows(&shown) {
            warn!("Input probe guard rejected a touch frame");
            return Taken::No;
        }
        let screen = windows_inject::virtual_screen();
        let contacts: Vec<_> = frame
            .iter()
            .map(|contact| {
                let (x, y) = desktop_pixel_to_pointer_location(contact.x, contact.y, screen);
                pointer(contact, x, y)
            })
            .collect();
        while self.last.is_some_and(|last| last.elapsed() < FRAME_SPACING) {
            std::hint::spin_loop();
        }
        let not_ready = windows::core::HRESULT::from_win32(ERROR_NOT_READY.0);
        let result = self.retry.call(
            || unsafe { InjectSyntheticPointerInput(handle.0, &contacts) },
            |error| error.code() == not_ready,
        );
        self.last = Some(Instant::now());
        let Err(error) = result else {
            super::log_injections(&shown);
            return Taken::Yes;
        };
        if let Some(count) = self.warned.note(error.code()) {
            warn!(%error, count, ?frame, ?screen, "Windows rejected touch input");
        }
        if error.code() == not_ready {
            Taken::NotYet
        } else {
            Taken::No
        }
    }
}

fn pointer(contact: &TouchContact, x: i32, y: i32) -> POINTER_TYPE_INFO {
    use pointer_flag::*;
    let flags = match contact.phase {
        TouchPhase::Down => DOWN | INRANGE | INCONTACT,
        TouchPhase::Move => UPDATE | INRANGE | INCONTACT,
        TouchPhase::Up => UP,
        TouchPhase::Cancel => UP | CANCELED,
    };
    let mut touch = POINTER_TOUCH_INFO {
        pointerInfo: POINTER_INFO {
            pointerType: PT_TOUCH,
            pointerId: u32::from(contact.slot),
            pointerFlags: POINTER_FLAGS(flags),
            ptPixelLocation: POINT { x, y },
            ..Default::default()
        },
        ..Default::default()
    };
    if contact.radius > 0 {
        touch.touchMask = TOUCH_MASK_CONTACTAREA;
        touch.rcContact = RECT {
            left: x - contact.radius,
            top: y - contact.radius,
            right: x + contact.radius,
            bottom: y + contact.radius,
        };
    }
    POINTER_TYPE_INFO {
        r#type: PT_TOUCH,
        Anonymous: POINTER_TYPE_INFO_0 { touchInfo: touch },
    }
}
