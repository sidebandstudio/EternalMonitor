//! Keep the root window's close paths distinct, and own its Windows tray icon.

use super::sign_in::Command;

fn hides_on_close(system_close: bool, tray_available: bool) -> bool {
    system_close && tray_available
}

#[derive(Debug, PartialEq, Eq)]
enum TrayCommand {
    Hide,
    Open,
}

fn sign_in_target(
    command: Option<Command>,
    tray_available: bool,
    hidden: bool,
) -> Option<TrayCommand> {
    match command {
        Some(Command::Minimise) if tray_available => Some(TrayCommand::Hide),
        Some(Command::Restore) if hidden => Some(TrayCommand::Open),
        _ => None,
    }
}

fn needs_hint(hid_window: bool, hint_shown: bool) -> bool {
    hid_window && !hint_shown
}

#[cfg(windows)]
pub(super) use imp::Tray;

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};

    use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    use windows::core::{w, HSTRING};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{
        DefSubclassProc, RemoveWindowSubclass, SHQueryUserNotificationState, SetWindowSubclass,
        NIN_BALLOONUSERCLICK, NIN_SELECT, QUNS_ACCEPTS_NOTIFICATIONS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, IsIconic, IsWindowVisible, PostMessageW,
        RegisterWindowMessageW, SetForegroundWindow, ShowWindow, TrackPopupMenu, MF_STRING,
        SC_CLOSE, SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, TPM_LAYOUTRTL, TPM_NONOTIFY,
        TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_LBUTTONUP,
        WM_NCDESTROY, WM_NULL, WM_SYSCOMMAND,
    };

    use super::{hides_on_close, needs_hint, sign_in_target, Command, TrayCommand};
    use crate::gui::{renderer, update_toast::imp as icons};
    use crate::i18n::{self, tr};

    const CALLBACK: u32 = WM_APP + 2;
    const HIDE_WINDOW: u32 = WM_APP + 3;
    const OPEN_WINDOW: u32 = WM_APP + 4;
    const SUBCLASS_ID: usize = 1;
    const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
    const MENU_OPEN: usize = 1;
    const MENU_QUIT: usize = 2;

    static ENABLED: AtomicBool = AtomicBool::new(false);
    static HID_WINDOW: AtomicBool = AtomicBool::new(false);

    pub(in crate::gui) struct Tray(Option<HWND>);

    impl Tray {
        pub(in crate::gui) fn new(cc: &eframe::CreationContext<'_>, enabled: bool) -> Self {
            let hwnd = cc.window_handle().ok().and_then(|handle| {
                let RawWindowHandle::Win32(window) = handle.as_raw() else {
                    return None;
                };
                let hwnd = HWND(window.hwnd.get() as _);
                let installed = unsafe {
                    let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
                    SetWindowSubclass(
                        hwnd,
                        Some(window_proc),
                        SUBCLASS_ID,
                        taskbar_created as usize,
                    )
                };
                if installed.as_bool() {
                    Some(hwnd)
                } else {
                    tracing::warn!("Could not install the system tray window handler");
                    None
                }
            });
            let tray = Self(hwnd);
            tray.set_enabled(enabled);
            tray
        }

        pub(in crate::gui) fn set_enabled(&self, enabled: bool) {
            let Some(hwnd) = self.0 else {
                return;
            };
            ENABLED.store(enabled, Ordering::Relaxed);
            if enabled {
                add_icon(hwnd);
            } else {
                icons::remove_tray_icon();
            }
        }

        pub(in crate::gui) fn is_hidden(&self) -> bool {
            self.0.is_some_and(|hwnd| unsafe {
                !IsWindowVisible(hwnd).as_bool() && IsIconic(hwnd).as_bool()
            })
        }

        pub(in crate::gui) fn sign_in_command(&self, command: Option<Command>) -> bool {
            let message = match sign_in_target(command, icons::has_tray_icon(), self.is_hidden()) {
                Some(TrayCommand::Hide) => HIDE_WINDOW,
                Some(TrayCommand::Open) => OPEN_WINDOW,
                None => return false,
            };
            self.post(message)
        }

        pub(in crate::gui) fn show_after_second_launch(&self) {
            if icons::has_tray_icon() {
                // A sign-in hide might already be queued. Open after it.
                self.post(OPEN_WINDOW);
            }
        }

        fn post(&self, message: u32) -> bool {
            self.0.is_some_and(|hwnd| unsafe {
                PostMessageW(hwnd, message, WPARAM(0), LPARAM(0)).is_ok()
            })
        }

        pub(in crate::gui) fn show_first_hide_hint(&self, hint_shown: bool) -> bool {
            needs_hint(HID_WINDOW.swap(false, Ordering::Relaxed), hint_shown)
                && unsafe { SHQueryUserNotificationState() }
                    .is_ok_and(|state| state == QUNS_ACCEPTS_NOTIFICATIONS)
                && icons::tray_balloon(
                    "EternalMonitor is still running",
                    "Your iPad stays connected. Click the icon in the system tray to open EternalMonitor, or right-click it to quit.",
                )
        }
    }

    fn add_icon(hwnd: HWND) {
        if let Err(error) = icons::add_tray_icon(hwnd, CALLBACK) {
            tracing::warn!(%error, "Could not add the system tray icon");
        }
    }

    unsafe fn hide_window(hwnd: HWND) {
        // A hidden but non-iconic Win32 window can still get egui UI passes.
        // Keep it minimized for eframe, then hide its taskbar button.
        if !IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
        let _ = ShowWindow(hwnd, SW_HIDE);
        renderer::pause_present_proof();
        HID_WINDOW.store(true, Ordering::Relaxed);
    }

    unsafe fn open_window(hwnd: HWND) {
        let command = if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        let _ = ShowWindow(hwnd, command);
        let _ = SetForegroundWindow(hwnd);
    }

    unsafe fn popup_menu(hwnd: HWND, location: WPARAM) -> windows::core::Result<()> {
        let menu = CreatePopupMenu()?;
        let choice: windows::core::Result<usize> = (|| {
            for (id, shown) in [
                (MENU_OPEN, tr("Open EternalMonitor")),
                (MENU_QUIT, tr("Quit EternalMonitor")),
            ] {
                let text = HSTRING::from(i18n::logical(shown).unwrap_or(shown));
                AppendMenuW(menu, MF_STRING, id, &text)?;
            }
            let x = location.0 as i16 as i32;
            let y = (location.0 >> 16) as i16 as i32;
            let mut flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
            if i18n::is_rtl() {
                flags |= TPM_LAYOUTRTL;
            }
            let _ = SetForegroundWindow(hwnd);
            let choice = TrackPopupMenu(menu, flags, x, y, 0, hwnd, None).0 as usize;
            let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            Ok(choice)
        })();
        let _ = DestroyMenu(menu);
        match choice? {
            MENU_OPEN => open_window(hwnd),
            MENU_QUIT => PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0))?,
            _ => {}
        }
        Ok(())
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        taskbar_created: usize,
    ) -> LRESULT {
        match message {
            WM_SYSCOMMAND
                if hides_on_close(
                    wparam.0 & 0xfff0 == SC_CLOSE as usize,
                    icons::has_tray_icon(),
                ) =>
            {
                hide_window(hwnd);
                return LRESULT(0);
            }
            HIDE_WINDOW => {
                if icons::has_tray_icon() {
                    hide_window(hwnd);
                } else {
                    let _ = ShowWindow(hwnd, SW_MINIMIZE);
                }
                return LRESULT(0);
            }
            OPEN_WINDOW => {
                open_window(hwnd);
                return LRESULT(0);
            }
            CALLBACK => {
                match (lparam.0 & 0xffff) as u32 {
                    NIN_SELECT | NIN_KEYSELECT | WM_LBUTTONUP | NIN_BALLOONUSERCLICK => {
                        open_window(hwnd);
                    }
                    WM_CONTEXTMENU => {
                        if let Err(error) = popup_menu(hwnd, wparam) {
                            tracing::warn!(%error, "Could not open the system tray menu");
                        }
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                icons::remove_tray_icon();
                let _ = RemoveWindowSubclass(hwnd, Some(window_proc), id);
            }
            message
                if message as usize == taskbar_created
                    && taskbar_created != 0
                    && ENABLED.load(Ordering::Relaxed) =>
            {
                add_icon(hwnd);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_system_close_with_an_available_icon_hides() {
        assert!(hides_on_close(true, true));
        assert!(!hides_on_close(true, false));
        assert!(!hides_on_close(false, true));
        assert!(!hides_on_close(false, false));
    }

    #[test]
    fn sign_in_uses_the_tray_when_available_and_reopens_a_hidden_window() {
        assert_eq!(
            sign_in_target(Some(Command::Minimise), true, false),
            Some(TrayCommand::Hide)
        );
        assert_eq!(sign_in_target(Some(Command::Minimise), false, false), None);
        assert_eq!(
            sign_in_target(Some(Command::Restore), true, true),
            Some(TrayCommand::Open)
        );
        assert_eq!(sign_in_target(Some(Command::Restore), true, false), None);
        assert_eq!(sign_in_target(None, true, false), None);
    }

    #[test]
    fn the_first_hide_offers_the_hint() {
        assert!(needs_hint(true, false));
        assert!(!needs_hint(false, false));
        assert!(!needs_hint(true, true));
    }
}
