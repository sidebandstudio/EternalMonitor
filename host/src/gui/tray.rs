//! Keep the root window's close paths distinct, and own its Windows tray icon.

#[cfg(target_os = "linux")]
mod linux;
pub(super) mod menu;
#[cfg(target_os = "linux")]
pub(crate) use linux::raise_linux_window;
#[cfg(target_os = "linux")]
pub(super) use linux::Tray;
#[cfg(windows)]
mod popup;
#[cfg(windows)]
pub(crate) use popup::closing::ClosingSign;
#[cfg(windows)]
pub(super) use popup::high_contrast;

use super::sign_in::Command;
#[cfg(any(windows, test))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(windows, test))]
use std::time::Duration;
use std::time::Instant;

#[cfg(any(windows, test))]
const ICON_RETRY_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg(any(windows, test))]
pub(super) enum IconStatus {
    Disabled,
    Available,
    Missing,
}

#[cfg(any(windows, test))]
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

/// The note where the window went: once, at the first close to the tray while
/// it can be shown, and never to a user who has found the icon before.
#[cfg(any(windows, test))]
fn offer_note(
    closed_to_tray: &AtomicBool,
    icon_used: &AtomicBool,
    used_before: bool,
    can_show: impl FnOnce() -> bool,
    show: impl FnOnce(),
) {
    let closed = closed_to_tray.swap(false, Ordering::Relaxed);
    if closed && !used_before && !icon_used.load(Ordering::Relaxed) && can_show() {
        show();
        icon_used.store(true, Ordering::Relaxed);
    }
}

#[cfg(windows)]
pub(super) use imp::Tray;

#[cfg(any(windows, target_os = "linux"))]
impl super::AnalyzerApp {
    #[cfg(windows)]
    /// The app's normal logic tick runs even when the host is minimized. Use
    /// its one copy of settings and stream state, never a second tray worker.
    pub(super) fn tray_controls(&mut self, client: &super::ClientSnapshot) {
        use menu::TrayAction;
        let mut show_at = None;
        while let Some(event) = popup::next() {
            self.tray.used();
            match event {
                popup::Event::Show(location) => show_at = Some(location),
                popup::Event::Act(action) => match action {
                    TrayAction::Open => self.tray.open(),
                    TrayAction::Quit => self.tray.quit(),
                    TrayAction::Disconnect => self.control.shared.disconnect_ipad(),
                    TrayAction::StopCamera => {
                        if let Some(camera) = self.control.shared.camera.get() {
                            camera.stop();
                        }
                    }
                    TrayAction::Mode(mode) => self.choose_in_tray(mode),
                },
            }
        }
        crate::gui::tray_icon::show_camera(self.camera_on().is_some());
        if show_at.is_none() && !popup::is_open() {
            return;
        }
        let view = self.tray_snapshot(client);
        if let Some(location) = show_at {
            self.tray.show_menu(location, view);
        } else {
            popup::update(view);
        }
    }

    fn tray_snapshot(&self, client: &super::ClientSnapshot) -> menu::TraySnapshot {
        use super::{ScreenMode, StreamState};
        use menu::Now;
        let stats = super::StatsSnapshot::take();
        let mode = self.screen_mode();
        let asking = || {
            let session = self.control.shared.session.lock();
            session.asking_for_code(Instant::now()).is_some()
        };
        let now = if client.info.is_some() {
            let shown = client.viewer().is_some();
            if shown && mode == ScreenMode::Second && self.second_screen_problem().is_some() {
                // As the home page says it.
                let (mirrors, _) = super::home::after_second_screen_failed(self.platform);
                if mirrors {
                    Now::Fallback
                } else {
                    Now::Stopped
                }
            } else if StreamState::of(&stats, client) == StreamState::Paused {
                Now::Paused
            } else {
                Now::Connected(client.on_usb())
            }
        } else if asking() {
            Now::Code
        } else if let Some(way) = self
            .in_the_way(&stats, client)
            .filter(|way| !way.still_connects)
        {
            Now::InTheWay(way.status)
        } else if self.disconnected(&stats) {
            Now::Disconnected
        } else if StreamState::of(&stats, client) != StreamState::Ready {
            Now::Starting
        } else {
            Now::Ready
        };
        menu::TraySnapshot {
            now,
            device: client
                .info
                .as_ref()
                .map(|info| info.device_name.clone())
                .unwrap_or_default(),
            mode: self.chosen_in_tray(),
            camera: self.camera_on(),
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};

    use eframe::egui_wgpu::winit::Rest;
    use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    use windows::core::{w, PCSTR};
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Shell::{
        DefSubclassProc, RemoveWindowSubclass, SHQueryUserNotificationState, SetWindowSubclass,
        NIN_BALLOONUSERCLICK, NIN_SELECT, QUNS_ACCEPTS_NOTIFICATIONS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumThreadWindows, GetClassNameW, IsIconic, IsWindowVisible, PostMessageW,
        RegisterWindowMessageW, SetForegroundWindow, ShowWindow, SC_CLOSE, SW_HIDE, SW_MINIMIZE,
        SW_RESTORE, SW_SHOW, SW_SHOWMINNOACTIVE, WM_APP, WM_CLOSE, WM_CONTEXTMENU,
        WM_LBUTTONDBLCLK, WM_NCDESTROY, WM_SYSCOMMAND,
    };

    use super::{
        hides_on_close, menu::TraySnapshot, offer_note, popup, sign_in_target, Command, IconStatus,
        TrayCommand,
    };
    use crate::gui::{renderer, tray_icon as icons};
    use crate::i18n::tr;

    const CALLBACK: u32 = WM_APP + 2;
    const HIDE_WINDOW: u32 = WM_APP + 3;
    const OPEN_WINDOW: u32 = WM_APP + 4;
    const SUBCLASS_ID: usize = 1;
    const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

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
                let ctx = cc.egui_ctx.clone();
                popup::install_waker(move || ctx.request_repaint());
            }
            let tray = Self(hwnd);
            if !popup::high_contrast() {
                dark_menus();
            }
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
                popup::close();
                icons::disable_tray();
            }
        }

        pub(super) fn used(&self) {
            ICON_USED.store(true, Ordering::Relaxed);
        }

        pub(in crate::gui) fn open(&self) {
            self.post(OPEN_WINDOW);
        }

        pub(super) fn quit(&self) {
            self.post(WM_CLOSE);
        }

        pub(super) fn show_menu(&self, location: WPARAM, view: TraySnapshot) {
            let Some(hwnd) = self.0.filter(|_| icons::has_tray_icon()) else {
                return;
            };
            if popup::click_closes() {
                return;
            }
            if !popup::high_contrast() {
                match popup::show(location, view.clone()) {
                    Ok(()) => return,
                    Err(error) => {
                        tracing::warn!(%error, "Could not show the small window, using a system menu")
                    }
                }
            }
            if let Err(error) = unsafe { popup::system_menu(hwnd, location, &view) } {
                tracing::warn!(%error, "Could not open the system tray menu");
                self.open();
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

        /// See [`offer_note`].
        pub(in crate::gui) fn offer_hide_hint(&self, icon_used: bool, connected: bool) {
            let can_show = || {
                self.is_hidden()
                    && unsafe { SHQueryUserNotificationState() }
                        .is_ok_and(|state| state == QUNS_ACCEPTS_NOTIFICATIONS)
            };
            offer_note(&CLOSED_TO_TRAY, &ICON_USED, icon_used, can_show, || {
                icons::show_tray_hint(
                    super::menu::label(tr("Still running")),
                    super::menu::label(if connected {
                        tr("Your iPad stays connected. Click the EternalMonitor icon next to the clock to come back.")
                    } else {
                        tr("Click the EternalMonitor icon next to the clock to come back.")
                    }),
                );
            });
        }

        /// A note next to the clock.
        pub(in crate::gui) fn note(&self, title: &str, body: &str) {
            icons::show_tray_hint(title, body);
        }

        /// Whether the icon was used, or the note about it shown, since the
        /// last call.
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
        Rest::allow(true);
        crate::gui::trim_working_set();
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
        popup::close();
        Rest::allow(false);
        let command = if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        let _ = ShowWindow(hwnd, command);
        let _ = SetForegroundWindow(hwnd);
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
                    NIN_SELECT | NIN_KEYSELECT | WM_CONTEXTMENU => {
                        popup::queue(popup::Event::Show(wparam));
                    }
                    WM_LBUTTONDBLCLK | NIN_BALLOONUSERCLICK => open_window(hwnd),
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                popup::shutdown();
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
    fn only_a_close_to_the_tray_offers_the_note_and_only_once() {
        let (closed, used) = (AtomicBool::new(false), AtomicBool::new(false));
        let mut settings = false;
        let close_and_offer = |settings: bool, close: bool, can_show: bool| {
            closed.store(close, Ordering::Relaxed);
            let mut shown = false;
            offer_note(&closed, &used, settings, || can_show, || shown = true);
            shown
        };
        assert!(!close_and_offer(settings, false, true), "not closed");
        assert!(!close_and_offer(settings, true, false), "in a game");
        assert!(close_and_offer(settings, true, true));
        assert!(!close_and_offer(settings, true, true), "once");
        // Saved, and taken from the app: also after a new start.
        settings |= used.swap(false, Ordering::Relaxed);
        assert!(!close_and_offer(settings, true, true), "once");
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
