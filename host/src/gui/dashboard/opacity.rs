//! The Windows renderer presents an opaque swap chain. Fading its drawing
//! alone darkens the readings without revealing the desktop beneath them.

use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GetWindowLongW, GetWindowTextW, SetLayeredWindowAttributes, SetWindowLongW,
    GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED,
};

use super::{window_title, Preferences};

#[derive(Default)]
pub(super) struct Opacity {
    // winit replaces the extended styles on lock and unlock.
    applied: Option<(u8, bool)>,
}

impl Opacity {
    pub(super) fn reset(&mut self) {
        self.applied = None;
    }

    pub(super) fn apply(&mut self, prefs: &Preferences) {
        let desired = prefs
            .overlay
            .then(|| ((prefs.opacity * 255.0).round() as u8, prefs.locked));
        if self.applied == desired {
            return;
        }
        let Some(window) = dashboard_window() else {
            return; // The viewport may still be opening. Try the next frame.
        };
        let (alpha, locked) = desired.unwrap_or((255, false));
        // SAFETY: the handle belongs to this thread's dashboard. Only change
        // the layered bit. winit needs it for click-through even at 100%.
        unsafe {
            let styles = GetWindowLongW(window, GWL_EXSTYLE);
            let layered = WS_EX_LAYERED.0 as i32;
            if alpha == 255 && !locked {
                if styles & layered != 0 {
                    SetWindowLongW(window, GWL_EXSTYLE, styles & !layered);
                }
            } else {
                if styles & layered == 0 {
                    SetWindowLongW(window, GWL_EXSTYLE, styles | layered);
                }
                if let Err(error) =
                    SetLayeredWindowAttributes(window, COLORREF(0), alpha, LWA_ALPHA)
                {
                    tracing::warn!(%error, "Could not set dashboard opacity");
                }
            }
        }
        self.applied = desired;
    }
}

/// eframe only hands out the main window handle. Look up the immediate
/// viewport on its own UI thread when the mode, lock or opacity changes.
pub(super) fn dashboard_window() -> Option<HWND> {
    struct Search {
        title: Vec<u16>,
        found: Option<HWND>,
    }
    unsafe extern "system" fn find(hwnd: HWND, data: LPARAM) -> BOOL {
        let search = &mut *(data.0 as *mut Search);
        let mut text = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut text) as usize;
        if n < text.len() - 1 && text[..n] == search.title {
            search.found = Some(hwnd);
            return false.into();
        }
        true.into()
    }
    let mut search = Search {
        title: window_title().encode_utf16().collect(),
        found: None,
    };
    // SAFETY: enumeration is synchronous. The callback borrows search
    // exclusively for this call and never retains a pointer to it.
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(find),
            LPARAM(&mut search as *mut Search as isize),
        );
    }
    search.found
}
