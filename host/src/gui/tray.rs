//! Keep the root window's close paths distinct, and own its Windows tray icon.

use super::sign_in::Command;
use std::time::{Duration, Instant};

const ICON_RETRY_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum IconStatus {
    Disabled,
    Available,
    Missing,
}

impl IconStatus {
    pub(super) fn should_retry(self, last_attempt: Option<Instant>, now: Instant) -> bool {
        self == Self::Missing
            && last_attempt.is_none_or(|last| now.duration_since(last) >= ICON_RETRY_INTERVAL)
    }

    fn should_restore_taskbar(self, hidden: bool) -> bool {
        self == Self::Missing && hidden
    }
}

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

fn needs_hint(closed_to_tray: bool, icon_used: bool) -> bool {
    closed_to_tray && !icon_used
}

#[cfg(windows)]
pub(super) use imp::Tray;

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};

    use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    use windows::core::{w, HSTRING, PCSTR};
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Shell::{
        DefSubclassProc, RemoveWindowSubclass, SHQueryUserNotificationState, SetWindowSubclass,
        NIN_BALLOONUSERCLICK, NIN_SELECT, QUNS_ACCEPTS_NOTIFICATIONS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, EnumThreadWindows, GetClassNameW, IsIconic,
        IsWindowVisible, PostMessageW, RegisterWindowMessageW, SetForegroundWindow, ShowWindow,
        TrackPopupMenu, MF_STRING, SC_CLOSE, SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
        SW_SHOWMINNOACTIVE, TPM_LAYOUTRTL, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP,
        WM_CLOSE, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NCDESTROY, WM_NULL, WM_SYSCOMMAND,
    };

    use super::{hides_on_close, needs_hint, sign_in_target, Command, IconStatus, TrayCommand};
    use crate::gui::{renderer, update_toast::imp as icons};
    use crate::i18n::{self, tr};

    const CALLBACK: u32 = WM_APP + 2;
    const HIDE_WINDOW: u32 = WM_APP + 3;
    const OPEN_WINDOW: u32 = WM_APP + 4;
    const SUBCLASS_ID: usize = 1;
    const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
    const MENU_OPEN: usize = 1;
    const MENU_QUIT: usize = 2;

    static CLOSED_TO_TRAY: AtomicBool = AtomicBool::new(false);
    static ICON_USED: AtomicBool = AtomicBool::new(false);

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
            if let Some(hwnd) = hwnd {
                forward_close_requests(hwnd);
            }
            let tray = Self(hwnd);
            dark_menus();
            tray.set_enabled(enabled);
            tray
        }

        pub(in crate::gui) fn set_enabled(&self, enabled: bool) {
            let Some(hwnd) = self.0 else {
                return;
            };
            if enabled {
                icons::enable_tray();
                refresh_icon(hwnd, false);
            } else {
                icons::disable_tray();
            }
        }

        pub(in crate::gui) fn retry_icon(&self) {
            if let Some(hwnd) = self.0 {
                refresh_icon(hwnd, false);
            }
        }

        pub(in crate::gui) fn is_hidden(&self) -> bool {
            self.0.is_some_and(is_hidden)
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

        /// After each close to the tray until the icon has been used once:
        /// Do Not Disturb drops the notice without a word to the app.
        pub(in crate::gui) fn offer_hide_hint(&self, icon_used: bool) {
            if needs_hint(CLOSED_TO_TRAY.swap(false, Ordering::Relaxed), icon_used)
                && self.is_hidden()
                && unsafe { SHQueryUserNotificationState() }
                    .is_ok_and(|state| state == QUNS_ACCEPTS_NOTIFICATIONS)
            {
                icons::show_tray_hint(
                    "EternalMonitor is still running",
                    "Your iPad stays connected. Open it from the tray icon (under ^) or by starting it again. Right-click the icon to quit.",
                );
            }
        }

        /// Whether the tray icon opened or quit the app since the last call.
        pub(in crate::gui) fn take_icon_used(&self) -> bool {
            ICON_USED.swap(false, Ordering::Relaxed)
        }
    }

    fn is_hidden(hwnd: HWND) -> bool {
        unsafe { !IsWindowVisible(hwnd).as_bool() && IsIconic(hwnd).as_bool() }
    }

    /// A normal `taskkill` asks the process's visible windows to close. In the
    /// tray the window is hidden, which leaves winit's event target, and that
    /// ignores WM_CLOSE: pass it on to the window.
    fn forward_close_requests(window: HWND) {
        unsafe extern "system" fn find(candidate: HWND, found: LPARAM) -> BOOL {
            let mut class = [0u16; 64];
            let length = GetClassNameW(candidate, &mut class) as usize;
            if String::from_utf16_lossy(&class[..length]) == "Winit Thread Event Target" {
                *(found.0 as *mut HWND) = candidate;
                return false.into();
            }
            true.into()
        }
        let mut target = HWND::default();
        unsafe {
            let _ = EnumThreadWindows(
                GetCurrentThreadId(),
                Some(find),
                LPARAM(&mut target as *mut HWND as isize),
            );
            if target.is_invalid()
                || !SetWindowSubclass(
                    target,
                    Some(event_target_proc),
                    SUBCLASS_ID,
                    window.0 as usize,
                )
                .as_bool()
            {
                tracing::warn!("Could not pass close requests on to the window");
            }
        }
    }

    unsafe extern "system" fn event_target_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        window: usize,
    ) -> LRESULT {
        match message {
            WM_CLOSE => {
                let _ = PostMessageW(HWND(window as _), WM_CLOSE, WPARAM(0), LPARAM(0));
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(event_target_proc), id);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }

    fn refresh_icon(hwnd: HWND, taskbar_created: bool) {
        let status = icons::refresh_tray(hwnd, CALLBACK, taskbar_created);
        if status == IconStatus::Missing && status.should_restore_taskbar(is_hidden(hwnd)) {
            let _ = unsafe { ShowWindow(hwnd, SW_SHOWMINNOACTIVE) };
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
    }

    /// Menus are dark whatever the Windows app mode, like the window.
    /// uxtheme exports these by ordinal only, from Windows 10 1903: 135
    /// SetPreferredAppMode and 136 FlushMenuThemes. Called before each menu
    /// in case something set the mode back.
    fn dark_menus() {
        type SetPreferredAppMode = unsafe extern "system" fn(i32) -> i32;
        type FlushMenuThemes = unsafe extern "system" fn();
        type Export = unsafe extern "system" fn() -> isize;
        static EXPORTS: std::sync::OnceLock<Option<(SetPreferredAppMode, FlushMenuThemes)>> =
            std::sync::OnceLock::new();
        const FORCE_DARK: i32 = 2;
        let exports = EXPORTS.get_or_init(|| {
            let build: u32 = crate::diagnostics::registry_string(
                "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
                "CurrentBuildNumber",
            )
            .trim()
            .parse()
            .unwrap_or(0);
            if build < 18362 {
                return None;
            }
            unsafe {
                let module = LoadLibraryW(w!("uxtheme.dll")).ok()?;
                let set_mode = GetProcAddress(module, PCSTR(135 as *const u8))?;
                let flush = GetProcAddress(module, PCSTR(136 as *const u8))?;
                Some((
                    std::mem::transmute::<Export, SetPreferredAppMode>(set_mode),
                    std::mem::transmute::<Export, FlushMenuThemes>(flush),
                ))
            }
        });
        if let Some((set_mode, flush)) = exports {
            unsafe {
                set_mode(FORCE_DARK);
                flush();
            }
        }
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
        dark_menus();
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
            MENU_OPEN => {
                ICON_USED.store(true, Ordering::Relaxed);
                open_window(hwnd);
            }
            MENU_QUIT => {
                ICON_USED.store(true, Ordering::Relaxed);
                PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0))?;
            }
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
                CLOSED_TO_TRAY.store(true, Ordering::Relaxed);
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
                    NIN_SELECT | NIN_KEYSELECT | WM_LBUTTONUP => {
                        ICON_USED.store(true, Ordering::Relaxed);
                        open_window(hwnd);
                    }
                    NIN_BALLOONUSERCLICK => open_window(hwnd),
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
                icons::disable_tray();
                let _ = RemoveWindowSubclass(hwnd, Some(window_proc), id);
            }
            message if message as usize == taskbar_created && taskbar_created != 0 => {
                refresh_icon(hwnd, true);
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
    fn each_close_to_the_tray_offers_the_hint_until_the_icon_is_used() {
        assert!(needs_hint(true, false));
        assert!(!needs_hint(false, false));
        assert!(!needs_hint(true, true));
    }

    #[test]
    fn a_missing_icon_retries_every_two_seconds() {
        let now = Instant::now();
        assert!(IconStatus::Missing.should_retry(None, now));
        assert!(!IconStatus::Missing.should_retry(Some(now), now + Duration::from_millis(1999)));
        assert!(IconStatus::Missing.should_retry(Some(now), now + Duration::from_secs(2)));
        assert!(!IconStatus::Available.should_retry(None, now));
        assert!(!IconStatus::Disabled.should_retry(None, now));
    }

    #[test]
    fn only_a_hidden_window_with_a_missing_icon_needs_its_taskbar_button_back() {
        assert!(IconStatus::Missing.should_restore_taskbar(true));
        assert!(!IconStatus::Missing.should_restore_taskbar(false));
        assert!(!IconStatus::Available.should_restore_taskbar(true));
        assert!(!IconStatus::Disabled.should_restore_taskbar(true));
    }
}
