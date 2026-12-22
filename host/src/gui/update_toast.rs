//! One Windows notification per new version. A notification-area icon with a
//! balloon works for an unpackaged app (toasts need a registered app ID), and
//! Windows 10 and 11 show the balloon as a regular notification. Clicking it,
//! or the icon, brings the window forward, where the banner is waiting.

use eframe::egui;

#[cfg(windows)]
pub fn show(ctx: &egui::Context, version: &str) {
    imp::show(ctx, version);
}

#[cfg(not(windows))]
pub fn show(_ctx: &egui::Context, version: &str) {
    tracing::info!(%version, "Update available (notifications are Windows-only)");
}

/// Dismisses the update notification.
pub fn hide() {
    #[cfg(windows)]
    imp::hide();
}

#[cfg(windows)]
pub(super) mod imp {
    use std::time::Instant;

    use eframe::egui;
    use parking_lot::Mutex;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_REALTIME,
        NIF_SHOWTIP, NIF_TIP, NIIF_LARGE_ICON, NIIF_RESPECT_QUIET_TIME, NIIF_USER, NIM_ADD,
        NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFYICONDATAW,
        NOTIFYICONIDENTIFIER, NOTIFYICON_VERSION_4, NOTIFY_ICON_DATA_FLAGS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, LoadIconW,
        PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage, IDI_APPLICATION, MSG,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WM_LBUTTONUP, WNDCLASSW,
    };

    use crate::gui::tray::IconStatus;

    const CALLBACK: u32 = WM_APP + 1;
    /// `NIN_SELECT | NINF_KEY`: Enter or Space on the icon.
    const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
    const ICON_ID: u32 = 1;
    const TOOLTIP: &str = "EternalMonitor";
    static CONTEXT: Mutex<Option<egui::Context>> = parking_lot::const_mutex(None);
    // Take or publish window handles here, then call the shell outside the lock.
    static ICONS: Mutex<Icons> = parking_lot::const_mutex(Icons {
        shutdown: false,
        tray_enabled: false,
        tray: None,
        update: None,
        last_tray_attempt: None,
        update_balloon: false,
    });

    struct Icons {
        shutdown: bool,
        tray_enabled: bool,
        tray: Option<isize>,
        update: Option<isize>,
        last_tray_attempt: Option<Instant>,
        update_balloon: bool,
    }

    // Called on the UI thread so a tray balloon can use the main window's icon.
    pub fn show(ctx: &egui::Context, version: &str) {
        let (tray, update) = {
            let mut icons = ICONS.lock();
            if icons.shutdown {
                return;
            }
            (icons.tray, icons.update.take())
        };
        close_update_window(update);
        // As written: Windows puts right-to-left text in order itself. Made
        // here, where the window's language is known.
        let written = |shown: String| crate::i18n::reading_order(&shown).unwrap_or(shown);
        let title = written(crate::gui::update_banner::available_title(version));
        let body = written(crate::i18n::tr("Click to open EternalMonitor and update.").into());
        if let Some(hwnd) = tray {
            match unsafe { balloon(HWND(hwnd as _), &title, &body, NIF_INFO) } {
                Ok(shown) => {
                    ICONS.lock().update_balloon |= shown;
                    tracing::info!(shown, "Update notification");
                }
                Err(error) => tracing::warn!(%error, "Could not show the update notification"),
            }
            return;
        }

        *CONTEXT.lock() = Some(ctx.clone());
        let spawned = std::thread::Builder::new()
            .name("update-notice".into())
            .spawn(move || {
                if let Err(error) = unsafe { run(&title, &body) } {
                    tracing::warn!(%error, "Could not show the update notification");
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "Could not start the update notification");
        }
    }

    fn bring_forward(ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    pub fn hide() {
        let (tray, update) = {
            let mut icons = ICONS.lock();
            let tray = icons
                .tray
                .filter(|_| std::mem::take(&mut icons.update_balloon));
            (tray, icons.update.take())
        };
        close_update_window(update);
        if let Some(hwnd) = tray {
            let mut data = icon_data(HWND(hwnd as _));
            data.uFlags = NIF_INFO;
            let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
        }
    }

    fn close_update_window(update: Option<isize>) {
        if let Some(hwnd) = update {
            let hwnd = HWND(hwnd as _);
            delete_icon(hwnd);
            let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }

    fn delete_icon(hwnd: HWND) {
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd)) };
    }

    fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            ..Default::default()
        }
    }

    fn copy(target: &mut [u16], text: &str) {
        let wide: Vec<u16> = text.encode_utf16().take(target.len() - 1).collect();
        target[..wide.len()].copy_from_slice(&wide);
        target[wide.len()] = 0;
    }

    pub(in crate::gui) fn shutdown() {
        let update = {
            let mut icons = ICONS.lock();
            icons.shutdown = true;
            icons.update.take()
        };
        close_update_window(update);
    }

    pub(in crate::gui) fn enable_tray() {
        let mut icons = ICONS.lock();
        if !icons.shutdown {
            icons.tray_enabled = true;
        }
    }

    pub(in crate::gui) fn disable_tray() {
        let tray = {
            let mut icons = ICONS.lock();
            icons.tray_enabled = false;
            icons.last_tray_attempt = None;
            icons.update_balloon = false;
            icons.tray.take()
        };
        if let Some(hwnd) = tray {
            delete_icon(HWND(hwnd as _));
        }
    }

    pub(in crate::gui) fn refresh_tray(
        hwnd: HWND,
        callback: u32,
        taskbar_created: bool,
    ) -> IconStatus {
        {
            let mut icons = ICONS.lock();
            if icons.shutdown || !icons.tray_enabled {
                return IconStatus::Disabled;
            }
            if taskbar_created {
                // Explorer discarded the old icon and any balloon it had queued.
                icons.tray = None;
                icons.update_balloon = false;
                icons.last_tray_attempt = None;
            }
            if icons.tray.is_some() {
                return IconStatus::Available;
            }
            let now = Instant::now();
            if !IconStatus::Missing.should_retry(icons.last_tray_attempt, now) {
                return IconStatus::Missing;
            }
            icons.last_tray_attempt = Some(now);
        }
        if let Err(error) = unsafe { add_icon(hwnd, callback, TOOLTIP, NIF_TIP | NIF_SHOWTIP) } {
            tracing::warn!(%error, "Could not add the system tray icon");
            return IconStatus::Missing;
        }
        if !unsafe { set_icon_version(hwnd) } {
            let error = windows::core::Error::from_win32();
            delete_icon(hwnd);
            tracing::warn!(%error, "Could not add the system tray icon");
            return IconStatus::Missing;
        }
        let mut icons = ICONS.lock();
        if icons.shutdown {
            drop(icons);
            delete_icon(hwnd);
            return IconStatus::Disabled;
        }
        icons.tray = Some(hwnd.0 as isize);
        let update = icons.update.take();
        drop(icons);
        close_update_window(update);
        IconStatus::Available
    }

    pub(in crate::gui) fn has_tray_icon() -> bool {
        tray_icon().is_some()
    }

    fn tray_icon() -> Option<HWND> {
        let icons = ICONS.lock();
        icons
            .tray
            .filter(|_| !icons.shutdown)
            .map(|hwnd| HWND(hwnd as _))
    }

    /// Where the icon is, in physical pixels.
    pub(in crate::gui) fn tray_icon_rect() -> Option<RECT> {
        let icon = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: tray_icon()?,
            uID: ICON_ID,
            ..Default::default()
        };
        unsafe { Shell_NotifyIconGetRect(&icon) }.ok()
    }

    /// Windows shows the icon's tooltip above everything, also above the
    /// small window that a click on the icon opens.
    pub(in crate::gui) fn set_tray_tooltip(on: bool) {
        let Some(hwnd) = tray_icon() else { return };
        let mut data = icon_data(hwnd);
        data.uFlags = NIF_TIP;
        if on {
            data.uFlags |= NIF_SHOWTIP;
            copy(&mut data.szTip, TOOLTIP);
        }
        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
            tracing::warn!(on, "Could not switch the system tray tooltip");
        }
    }

    pub(in crate::gui) fn show_tray_hint(title: &str, body: &str) {
        let Some(hwnd) = tray_icon() else { return };
        match unsafe { balloon(hwnd, title, body, NIF_INFO | NIF_REALTIME) } {
            // The hint took the place of an update notice still on screen.
            Ok(true) => ICONS.lock().update_balloon = false,
            Ok(false) => tracing::warn!("Could not show the system tray hint"),
            Err(error) => tracing::warn!(%error, "Could not show the system tray hint"),
        }
    }

    pub(in crate::gui) unsafe fn app_icon(
    ) -> windows::core::Result<windows::Win32::UI::WindowsAndMessaging::HICON> {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        // winresource embeds the app icon as resource 1.
        LoadIconW(instance, PCWSTR(1 as _)).or_else(|_| LoadIconW(None, IDI_APPLICATION))
    }

    unsafe fn add_icon(
        hwnd: HWND,
        callback: u32,
        tooltip: &str,
        tooltip_flags: NOTIFY_ICON_DATA_FLAGS,
    ) -> windows::core::Result<()> {
        let mut data = icon_data(hwnd);
        data.uFlags = NIF_ICON | NIF_MESSAGE | tooltip_flags;
        data.uCallbackMessage = callback;
        data.hIcon = app_icon()?;
        copy(&mut data.szTip, tooltip);
        if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
            return Err(windows::core::Error::from_win32());
        }
        Ok(())
    }

    unsafe fn set_icon_version(hwnd: HWND) -> bool {
        let mut data = icon_data(hwnd);
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool()
    }

    unsafe fn balloon(
        hwnd: HWND,
        title: &str,
        body: &str,
        flags: NOTIFY_ICON_DATA_FLAGS,
    ) -> windows::core::Result<bool> {
        let mut data = icon_data(hwnd);
        data.uFlags = flags;
        data.hBalloonIcon = app_icon()?;
        data.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON | NIIF_RESPECT_QUIET_TIME;
        copy(&mut data.szInfoTitle, title);
        copy(&mut data.szInfo, body);
        Ok(Shell_NotifyIconW(NIM_MODIFY, &data).as_bool())
    }

    unsafe fn run(title: &str, body: &str) -> windows::core::Result<()> {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("EternalMonitorUpdateNotice");
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        };
        // Registering twice fails harmlessly when a second version arrives.
        RegisterClassW(&window_class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("EternalMonitor update"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            // A hidden top-level window: the shell does not show balloons
            // reliably for message-only windows.
            None,
            None,
            instance,
            None,
        )?;
        // Add the icon and set its version first; the balloon is a separate
        // modify, which the shell shows more reliably than one sent with NIM_ADD.
        if let Err(error) = add_icon(hwnd, CALLBACK, "EternalMonitor update available", NIF_TIP) {
            let _ = DestroyWindow(hwnd);
            return Err(error);
        }
        let mut icons = ICONS.lock();
        if icons.shutdown {
            drop(icons);
            delete_icon(hwnd);
            let _ = DestroyWindow(hwnd);
            return Ok(());
        }
        let previous = icons.update.replace(hwnd.0 as isize);
        drop(icons);
        close_update_window(previous);
        let _ = set_icon_version(hwnd);
        let shown = match balloon(hwnd, title, body, NIF_INFO) {
            Ok(shown) => shown,
            Err(error) => {
                let _ = DestroyWindow(hwnd);
                return Err(error);
            }
        };
        tracing::info!(shown, "Update notification");
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        Ok(())
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            CALLBACK => {
                // NOTIFYICON_VERSION_4: the event is the low word of lParam.
                let event = (lparam.0 & 0xFFFF) as u32;
                if [
                    NIN_BALLOONUSERCLICK,
                    NIN_SELECT,
                    NIN_KEYSELECT,
                    WM_LBUTTONUP,
                ]
                .contains(&event)
                    && ICONS.lock().update == Some(hwnd.0 as isize)
                {
                    if let Some(ctx) = CONTEXT.lock().clone() {
                        bring_forward(&ctx);
                    }
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let owned = ICONS
                    .lock()
                    .update
                    .take_if(|current| *current == hwnd.0 as isize);
                if owned.is_some() {
                    delete_icon(hwnd);
                }
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}
