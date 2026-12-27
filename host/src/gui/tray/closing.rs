//! The small sign of a launch that waits for the old host to close
//! (`single_instance`): why nothing opens yet. It has nothing to press and
//! goes by itself. It is there before the window, so it has a thread of its
//! own.
use super::super::menu::label;
use super::paint;
use crate::i18n::{self, tr};
use std::cell::Cell;
use std::sync::mpsc;
use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS: PCWSTR = w!("EternalMonitor.Closing");

/// The sign stands until this is dropped.
pub(crate) struct ClosingSign {
    /// Its thread, once there is something to end.
    shown: mpsc::Receiver<u32>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ClosingSign {
    pub(crate) fn show() -> Self {
        let (ready, shown) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("closing-sign".into())
            .spawn(move || {
                let choice = crate::settings::SettingsFile::load().language;
                i18n::activate(i18n::resolve(choice.as_deref()));
                let fonts = paint::load_fonts();
                if unsafe { open() }.is_ok() {
                    let _ = ready.send(unsafe { GetCurrentThreadId() });
                    let mut message = MSG::default();
                    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
                        unsafe { DispatchMessageW(&message) };
                    }
                }
                for font in fonts {
                    let _ = unsafe { RemoveFontMemResourceEx(font) };
                }
            })
            .ok();
        Self { shown, thread }
    }
}

impl Drop for ClosingSign {
    fn drop(&mut self) {
        // Windows takes the window with its thread. Alt+F4 may have ended it.
        if let Ok(id) = self.shown.recv() {
            let _ = unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What it says, in reading order.
pub(super) fn lines() -> [&'static str; 2] {
    [
        tr("EternalMonitor is still closing"),
        tr("It opens again in a moment."),
    ]
    .map(label)
}

thread_local! {
    static DPI: Cell<u32> = const { Cell::new(96) };
}

/// In the middle of the screen the user clicked on.
unsafe fn open() -> Result<()> {
    let instance: HINSTANCE = GetModuleHandleW(None)?.into();
    RegisterClassW(&WNDCLASSW {
        hInstance: instance,
        lpszClassName: CLASS,
        lpfnWndProc: Some(window_proc),
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        style: CS_DROPSHADOW,
        ..Default::default()
    });
    let mut at = POINT::default();
    let _ = GetCursorPos(&mut at);
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let _ = GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut monitor);
    let work = monitor.rcWork;
    let lines = lines();
    // A screen reader says the title of a window that opens.
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        CLASS,
        &HSTRING::from(lines.join(". ")),
        WS_POPUP,
        work.left,
        work.top,
        1,
        1,
        None,
        None,
        instance,
        None,
    )?;
    let dpi = GetDpiForWindow(hwnd).max(96);
    DPI.set(dpi);
    let (width, height) = size(dpi, lines);
    let left = work.left + (work.right - work.left - width) / 2;
    let top = work.top + (work.bottom - work.top - height) / 2;
    SetWindowPos(hwnd, None, left, top, width, height, SWP_NOZORDER)?;
    paint::frame(hwnd);
    // A test doesn't put it on anyone's screen.
    let _ = ShowWindow(hwnd, if cfg!(test) { SW_HIDE } else { SW_SHOW });
    Ok(())
}

/// In pixels.
pub(super) fn size(dpi: u32, lines: [&str; 2]) -> (i32, i32) {
    let px = |v: f32| (v * dpi as f32 / 96.0).round() as i32;
    let (width, height) = paint::sign_size((dpi, i18n::is_rtl()), lines);
    (px(width), px(height))
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let lines = lines();
            let dpi = DPI.get();
            paint::sign((dpi, i18n::is_rtl()), dc, size(dpi, lines), lines);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_stands_until_it_is_dropped() {
        let window = || unsafe { FindWindowW(CLASS, None) };
        let sign = ClosingSign::show();
        while window().is_err() {
            let ended = sign
                .thread
                .as_ref()
                .is_none_or(|thread| thread.is_finished());
            assert!(!ended, "it never came");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // `single_instance` finds the host's window by that title.
        let mut title = [0; 200];
        let length = unsafe { GetWindowTextW(window().unwrap(), &mut title) };
        assert!(length > 20, "{length}");
        drop(sign);
        assert!(window().is_err());
    }
}
