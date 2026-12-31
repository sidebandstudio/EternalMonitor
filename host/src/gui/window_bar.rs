//! Windows 11 draws the window's bar in the app's own colours. Windows 10
//! doesn't know how and keeps its own, and so does high contrast.

use eframe::egui::Color32;
use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT,
    DWMWA_TEXT_COLOR, DWMWINDOWATTRIBUTE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    WM_NCACTIVATE, WM_NCDESTROY, WM_SETTINGCHANGE, WM_THEMECHANGED,
};

use super::theme::{BORDER_STRONG, CANVAS, TEXT, TEXT_MUTED};
use super::tray::high_contrast;

const SUBCLASS_ID: usize = 3;

pub(super) fn ours(cc: &eframe::CreationContext<'_>) {
    let Ok(RawWindowHandle::Win32(window)) = cc.window_handle().map(|handle| handle.as_raw())
    else {
        return;
    };
    let hwnd = HWND(window.hwnd.get() as _);
    // SAFETY: the window is this thread's own, and the handler goes with it.
    // Without the handler the bar stays as Windows has it.
    unsafe {
        if SetWindowSubclass(hwnd, Some(window_proc), SUBCLASS_ID, 0).as_bool() {
            paint(hwnd, GetActiveWindow() == hwnd);
        }
    }
}

/// The bar, its text and the window's edge: ours, or Windows' own with high
/// contrast.
fn colors(high_contrast: bool, active: bool) -> [(DWMWINDOWATTRIBUTE, u32); 3] {
    let color = |ours: Color32| match high_contrast {
        true => DWMWA_COLOR_DEFAULT,
        false => u32::from_le_bytes([ours.r(), ours.g(), ours.b(), 0]),
    };
    let text = if active { TEXT } else { TEXT_MUTED };
    [
        (DWMWA_CAPTION_COLOR, color(CANVAS)),
        (DWMWA_TEXT_COLOR, color(text)),
        (DWMWA_BORDER_COLOR, color(BORDER_STRONG)),
    ]
}

unsafe fn paint(hwnd: HWND, active: bool) {
    for (key, value) in colors(high_contrast(), active) {
        // Windows 10 says no.
        let _ = DwmSetWindowAttribute(
            hwnd,
            key,
            (&raw const value).cast(),
            size_of::<u32>() as u32,
        );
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
        WM_NCACTIVATE => paint(hwnd, wparam.0 != 0),
        // High contrast may have come or gone.
        WM_SETTINGCHANGE | WM_THEMECHANGED => paint(hwnd, GetActiveWindow() == hwnd),
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(hwnd, Some(window_proc), id);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_has_our_colors_and_with_high_contrast_windows_own() {
        let [bar, text, edge] = colors(false, true);
        // As Windows takes them: 0x00BBGGRR.
        assert_eq!(bar, (DWMWA_CAPTION_COLOR, 0x000b_0a0a));
        assert_eq!(text, (DWMWA_TEXT_COLOR, 0x00f5_f4f4));
        assert_eq!(edge, (DWMWA_BORDER_COLOR, 0x003b_3434));
        let behind = colors(false, false);
        assert_eq!((behind[0], behind[2]), (bar, edge));
        assert_eq!(behind[1], (DWMWA_TEXT_COLOR, 0x00aa_a1a1), "quieter");
        for active in [false, true] {
            for (_, color) in colors(true, active) {
                assert_eq!(color, DWMWA_COLOR_DEFAULT);
            }
        }
    }
}
