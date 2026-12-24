//! The window of the ring around the Pencil (`pen_mark`): on top of
//! everything, taking no click, no focus and no pen, and left out of
//! recordings. It ends with this process, however that ends.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::time::Instant;

use tracing::{debug, warn};
use windows::core::{w, Result};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, MonitorFromPoint, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, INFINITE};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MsgWaitForMultipleObjectsEx,
    PeekMessageW, RegisterClassW, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    UpdateLayeredWindow, HTTRANSPARENT, HWND_TOPMOST, MSG, MWMO_INPUTAVAILABLE, PM_REMOVE,
    QS_ALLINPUT, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WM_NCHITTEST, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use super::pen_mark::{picture, side, Look, Newest, Pen, Place, Ring};

/// How much of the ring is left under a tip that draws, of 255.
const FAINT: u8 = 70;

/// Wakes the thread that has the ring's window: there is a new place.
#[derive(Debug, Clone)]
pub(super) struct Window(Arc<OwnedHandle>);

impl Window {
    /// `None` if Windows gives no event or thread: then there is no ring.
    pub(super) fn open(newest: Arc<Newest>) -> Option<Self> {
        let news = unsafe { CreateEventW(None, false, false, None) }
            .inspect_err(|error| warn!(%error, "No ring around the Pencil"))
            .ok()?;
        // SAFETY: a new event, which nothing else closes.
        let window = Self(Arc::new(unsafe { OwnedHandle::from_raw_handle(news.0) }));
        let news = window.clone();
        std::thread::Builder::new()
            .name("pen-ring".into())
            .spawn(move || {
                if let Err(error) = unsafe { run(&newest, &news) } {
                    warn!(%error, "The ring around the Pencil ended");
                }
            })
            .inspect_err(|error| warn!(%error, "No ring around the Pencil"))
            .ok()?;
        Some(window)
    }

    fn event(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    /// Never waits.
    pub(super) fn wake(&self) {
        let _ = unsafe { SetEvent(self.event()) };
    }
}

unsafe fn run(newest: &Newest, news: &Window) -> Result<()> {
    // The pen's places are real pixels on every monitor.
    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let mut shown = Shown::new()?;
    let mut ring = Ring::default();
    let mut again: Option<Instant> = None;
    loop {
        let wait = again.map_or(INFINITE, |at| {
            let left = at.saturating_duration_since(Instant::now());
            left.as_millis() as u32 + 1
        });
        let events = [news.event()];
        MsgWaitForMultipleObjectsEx(Some(&events), wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        let mut message = MSG::default();
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&message);
        }
        let place = newest.get();
        if place.pen == Pen::Over {
            return Ok(());
        }
        let look;
        (look, again) = ring.look(place.pen, Instant::now());
        shown.show(look, place)?;
    }
}

unsafe extern "system" fn procedure(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

/// The window, and what it shows.
struct Shown {
    hwnd: HWND,
    look: Look,
    at: (i32, i32),
    dpi: u32,
}

impl Shown {
    unsafe fn new() -> Result<Self> {
        let instance = GetModuleHandleW(None)?.into();
        let class = w!("EternalMonitor.PenRing");
        // Again after an earlier ring it is there already.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            // Layered and transparent: Windows looks for what is under the
            // pen or the pointer as if it weren't there.
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            instance,
            None,
        )?;
        // Before Windows 10 2004 a recording has the ring in it.
        if let Err(error) = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) {
            debug!(%error, "Recordings will show the ring around the Pencil");
        }
        Ok(Self {
            hwnd,
            look: Look::Hidden,
            at: (0, 0),
            dpi: 0,
        })
    }

    unsafe fn show(&mut self, look: Look, place: Place) -> Result<()> {
        if look == Look::Hidden {
            if self.look != look {
                self.look = look;
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            return Ok(());
        }
        let at = (place.x, place.y);
        let dpi = dpi_at(at);
        let moved = at != self.at;
        self.at = at;
        if look != self.look || dpi != self.dpi {
            let appears = self.look == Look::Hidden;
            (self.look, self.dpi) = (look, dpi);
            self.paint()?;
            if appears {
                // Over a window that came to the top meanwhile.
                self.place(HWND_TOPMOST, SWP_SHOWWINDOW)?;
            }
        } else if moved {
            self.place(HWND::default(), SWP_NOZORDER)?;
        }
        Ok(())
    }

    /// The window's corner, for its middle to be where the pen is.
    fn corner(&self) -> POINT {
        let half = side(self.dpi) / 2;
        POINT {
            x: self.at.0 - half,
            y: self.at.1 - half,
        }
    }

    unsafe fn place(
        &self,
        after: HWND,
        flags: windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS,
    ) -> Result<()> {
        let POINT { x, y } = self.corner();
        let still = SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOSENDCHANGING;
        SetWindowPos(self.hwnd, after, x, y, 0, 0, still | flags)
    }

    /// Gives Windows the picture, with the window where it belongs.
    unsafe fn paint(&self) -> Result<()> {
        let side = side(self.dpi);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: side,
                biHeight: -side,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let picture = picture(self.dpi);
        // SAFETY: the bitmap has `side * side` pixels of four bytes, as many
        // as the picture.
        std::ptr::copy_nonoverlapping(picture.as_ptr(), bits.cast(), picture.len());
        let canvas = CreateCompatibleDC(None);
        let before = SelectObject(canvas, bitmap);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: if self.look == Look::Faint { FAINT } else { 255 },
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let painted = UpdateLayeredWindow(
            self.hwnd,
            None,
            Some(&self.corner()),
            Some(&SIZE { cx: side, cy: side }),
            canvas,
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(canvas, before);
        let _ = DeleteDC(canvas);
        let _ = DeleteObject(bitmap);
        painted
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

/// The scale of the monitor at a desktop pixel, 96 for 100%.
unsafe fn dpi_at((x, y): (i32, i32)) -> u32 {
    let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
    let (mut dpi, mut dpi_y) = (0, 0);
    match GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) {
        Ok(()) => dpi,
        Err(_) => 96,
    }
}
