//! The window is dark from the start. It stays hidden until its first frame
//! is ready, but the system can show it a moment before that frame, over a
//! background of its own, which is white. Also when it comes back from the
//! tray, where its frames are gone.

#[cfg(any(windows, target_os = "macos"))]
use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};

#[cfg(target_os = "macos")]
pub(super) fn dark(cc: &eframe::CreationContext<'_>) {
    use objc2::{class, msg_send, runtime::AnyObject};
    let Ok(RawWindowHandle::AppKit(handle)) = cc.window_handle().map(|handle| handle.as_raw())
    else {
        return;
    };
    let view: *mut AnyObject = handle.ns_view.as_ptr().cast();
    let [red, green, blue] =
        [0, 1, 2].map(|part| f64::from(super::theme::CANVAS.to_array()[part]) / 255.0);
    // SAFETY: plain AppKit calls on the main thread, where eframe makes the
    // app, with the view of the window it just made.
    unsafe {
        let color: *mut AnyObject = msg_send![
            class!(NSColor),
            colorWithSRGBRed: red,
            green: green,
            blue: blue,
            alpha: 1.0_f64
        ];
        let window: *mut AnyObject = msg_send![view, window];
        if !window.is_null() {
            let _: () = msg_send![window, setBackgroundColor: color];
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn dark(_: &eframe::CreationContext<'_>) {}

#[cfg(windows)]
pub(super) use imp::dark;

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClientRect, WM_ERASEBKGND, WM_NCDESTROY, WM_SHOWWINDOW,
    };

    use super::*;
    use crate::gui::theme::CANVAS;

    const SUBCLASS_ID: usize = 2;
    /// The window is on its way to the screen, with nothing on it yet.
    static BARE: AtomicBool = AtomicBool::new(false);

    pub(in crate::gui) fn dark(cc: &eframe::CreationContext<'_>) {
        if let Ok(RawWindowHandle::Win32(window)) = cc.window_handle().map(|handle| handle.as_raw())
        {
            watch(HWND(window.hwnd.get() as _));
        }
    }

    fn watch(hwnd: HWND) {
        // SAFETY: the window is this thread's own, and the handler goes with it.
        if !unsafe { SetWindowSubclass(hwnd, Some(window_proc), SUBCLASS_ID, 0) }.as_bool() {
            tracing::warn!("The window may be white for a moment when it opens");
        }
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        _: usize,
    ) -> LRESULT {
        match message {
            WM_SHOWWINDOW => BARE.store(wparam.0 != 0, Ordering::Relaxed),
            // Once per show: later its frames cover everything, and a fill
            // between two of them could flicker while it is resized.
            WM_ERASEBKGND if BARE.swap(false, Ordering::Relaxed) => {
                fill(hwnd, HDC(wparam.0 as _));
                return LRESULT(1);
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(window_proc), id);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }

    unsafe fn fill(hwnd: HWND, dc: HDC) {
        let mut room = RECT::default();
        let [red, green, blue, _] = CANVAS.to_array();
        if GetClientRect(hwnd, &mut room).is_ok() {
            let brush = CreateSolidBrush(COLORREF(u32::from_le_bytes([red, green, blue, 0])));
            FillRect(dc, &room, brush);
            let _ = DeleteObject(brush);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::core::w;
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, GetDC, GetPixel, ReleaseDC,
            SelectObject, SetPixel,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, SendMessageW, WINDOW_EX_STYLE, WS_POPUP,
        };

        /// Every time the window is shown it is dark once, and otherwise
        /// left alone. It never comes on the screen here.
        #[test]
        fn the_window_is_dark_before_its_first_frame() {
            const WHITE: COLORREF = COLORREF(0x00ff_ffff);
            let dark = COLORREF(0x000b_0a0a);
            unsafe {
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!("first look"),
                    WS_POPUP,
                    0,
                    0,
                    40,
                    40,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                watch(hwnd);
                let screen = GetDC(None);
                let dc = CreateCompatibleDC(screen);
                let picture = CreateCompatibleBitmap(screen, 40, 40);
                let before = SelectObject(dc, picture);
                let erase = || {
                    SetPixel(dc, 20, 20, WHITE);
                    SendMessageW(hwnd, WM_ERASEBKGND, WPARAM(dc.0 as _), LPARAM(0));
                    GetPixel(dc, 20, 20)
                };
                for _ in 0..2 {
                    SendMessageW(hwnd, WM_SHOWWINDOW, WPARAM(1), LPARAM(0));
                    assert_eq!(erase(), dark);
                    assert_ne!(erase(), dark, "only the first time");
                }
                SendMessageW(hwnd, WM_SHOWWINDOW, WPARAM(0), LPARAM(0));
                assert_ne!(erase(), dark, "not while it hides");
                SelectObject(dc, before);
                let _ = DeleteObject(picture);
                let _ = DeleteDC(dc);
                ReleaseDC(None, screen);
                DestroyWindow(hwnd).unwrap();
            }
        }
    }
}
