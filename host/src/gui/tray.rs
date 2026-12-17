//! System tray icon and dark-themed context menu.
//!
//! Keeps EternalMonitor accessible when its window is suspended in the
//! background (on close or when started with Windows). The context menu is
//! a custom borderless Win32 popup drawn in EternalMonitor's own palette from
//! [`super::theme`] so it matches the main window even on Windows 10/11 where
//! standard Win32 menus stay light or system-grey.

use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex as StdMutex};
use std::time::Duration;

use eframe::egui;
use parking_lot::Mutex;

#[cfg(any(windows, test))]
use crate::control::CaptureTarget;
use crate::control::SharedControl;
#[cfg(any(windows, test))]
use crate::stats::PIPELINE_STATS;

/// User action chosen from the tray icon or its right-click panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    SetMirror,
    SetExtend,
    StartStream,
    StopStream,
    RestartStream,
    Quit,
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatusTone {
    Live,
    Ready,
    Paused,
    Stopped,
}

/// Point-in-time state displayed in the tray menu and tooltip.
#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TraySnapshot {
    pub pipeline_running: bool,
    pub waiting_for_port: bool,
    pub second_screen: bool,
    pub client_name: Option<String>,
    pub capture_blocked: bool,
}

#[cfg(windows)]
impl TraySnapshot {
    pub(crate) fn take(shared: &SharedControl) -> Self {
        let stats = PIPELINE_STATS.lock();
        let pipeline_running = stats.pipeline_running;
        drop(stats);

        let waiting_for_port = crate::startup::port::held().is_some();
        let second_screen = matches!(
            *shared.capture_target.lock(),
            CaptureTarget::VirtualExtended
        );
        let session = shared.session.lock();
        let client_name = session.client_info().map(|info| info.device_name);
        drop(session);
        let capture_blocked = shared.capture_block.lock().is_some();

        Self {
            pipeline_running,
            waiting_for_port,
            second_screen,
            client_name,
            capture_blocked,
        }
    }
}

#[cfg(any(windows, test))]
impl TraySnapshot {
    pub(crate) fn status_line(&self) -> (StatusTone, String) {
        if !self.pipeline_running && !self.waiting_for_port {
            (StatusTone::Stopped, "Stopped".to_string())
        } else if self.waiting_for_port && !self.pipeline_running {
            (StatusTone::Paused, "Waiting for port".to_string())
        } else if let Some(name) = &self.client_name {
            if self.capture_blocked {
                (StatusTone::Paused, format!("Paused · {name}"))
            } else {
                (StatusTone::Live, format!("Streaming · {name}"))
            }
        } else {
            (StatusTone::Ready, "Ready · Waiting for an iPad".to_string())
        }
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryKind {
    Header,
    Section,
    Action(TrayAction),
    Divider,
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MenuEntry {
    pub kind: EntryKind,
    pub label: String,
    pub subtitle: Option<String>,
    pub active: bool,
    pub accent: bool,
    pub danger: bool,
    pub tone: Option<StatusTone>,
}

/// Pure menu description built from [`TraySnapshot`] (shared with unit tests).
#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MenuModel {
    pub entries: Vec<MenuEntry>,
}

#[cfg(any(windows, test))]
impl MenuModel {
    pub(crate) fn from_snapshot(snap: &TraySnapshot) -> Self {
        let (tone, status_text) = snap.status_line();
        let mut entries = vec![
            MenuEntry {
                kind: EntryKind::Header,
                label: "EternalMonitor".to_string(),
                subtitle: Some(status_text),
                active: false,
                accent: false,
                danger: false,
                tone: Some(tone),
            },
            MenuEntry {
                kind: EntryKind::Action(TrayAction::Open),
                label: "Open EternalMonitor".to_string(),
                subtitle: None,
                active: false,
                accent: false,
                danger: false,
                tone: None,
            },
            MenuEntry {
                kind: EntryKind::Divider,
                label: String::new(),
                subtitle: None,
                active: false,
                accent: false,
                danger: false,
                tone: None,
            },
            MenuEntry {
                kind: EntryKind::Section,
                label: "DISPLAY MODE".to_string(),
                subtitle: None,
                active: false,
                accent: false,
                danger: false,
                tone: None,
            },
            MenuEntry {
                kind: EntryKind::Action(TrayAction::SetMirror),
                label: "Mirror my screen".to_string(),
                subtitle: None,
                active: !snap.second_screen,
                accent: !snap.second_screen,
                danger: false,
                tone: None,
            },
            MenuEntry {
                kind: EntryKind::Action(TrayAction::SetExtend),
                label: "Extend (Second screen)".to_string(),
                subtitle: None,
                active: snap.second_screen,
                accent: snap.second_screen,
                danger: false,
                tone: None,
            },
            MenuEntry {
                kind: EntryKind::Divider,
                label: String::new(),
                subtitle: None,
                active: false,
                accent: false,
                danger: false,
                tone: None,
            },
            MenuEntry {
                kind: EntryKind::Section,
                label: "STREAM".to_string(),
                subtitle: None,
                active: false,
                accent: false,
                danger: false,
                tone: None,
            },
        ];

        if snap.pipeline_running {
            entries.push(MenuEntry {
                kind: EntryKind::Action(TrayAction::RestartStream),
                label: "Restart stream".to_string(),
                subtitle: None,
                active: false,
                accent: false,
                danger: false,
                tone: None,
            });
            entries.push(MenuEntry {
                kind: EntryKind::Action(TrayAction::StopStream),
                label: "Stop streaming".to_string(),
                subtitle: None,
                active: false,
                accent: false,
                danger: true,
                tone: None,
            });
        } else if snap.waiting_for_port {
            entries.push(MenuEntry {
                kind: EntryKind::Action(TrayAction::StopStream),
                label: "Stop streaming".to_string(),
                subtitle: None,
                active: false,
                accent: false,
                danger: true,
                tone: None,
            });
        } else {
            entries.push(MenuEntry {
                kind: EntryKind::Action(TrayAction::StartStream),
                label: "Start streaming".to_string(),
                subtitle: None,
                active: false,
                accent: true,
                danger: false,
                tone: None,
            });
        }

        entries.push(MenuEntry {
            kind: EntryKind::Divider,
            label: String::new(),
            subtitle: None,
            active: false,
            accent: false,
            danger: false,
            tone: None,
        });
        entries.push(MenuEntry {
            kind: EntryKind::Action(TrayAction::Quit),
            label: "Quit EternalMonitor".to_string(),
            subtitle: None,
            active: false,
            accent: false,
            danger: true,
            tone: None,
        });

        Self { entries }
    }
}

/// Work-area bounds in physical pixels `(left, top, right, bottom)`.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Places a popup of size `(width, height)` near `(cursor_x, cursor_y)` inside `work`.
#[cfg(any(windows, test))]
pub(crate) fn place_popup(
    cursor_x: i32,
    cursor_y: i32,
    width: i32,
    height: i32,
    work: Bounds,
    margin: i32,
) -> (i32, i32) {
    let min_x = work.left + margin;
    let max_x = (work.right - width - margin).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - height - margin).max(min_y);

    // Prefer opening above the cursor when near the bottom taskbar; otherwise below.
    let prefer_above = cursor_y + height + margin > work.bottom && cursor_y - height >= min_y;
    let raw_y = if prefer_above {
        cursor_y - height
    } else {
        cursor_y
    };

    // Prefer opening to the right unless clipped by the right edge.
    let raw_x = if cursor_x + width + margin > work.right && cursor_x - width >= min_x {
        cursor_x - width
    } else {
        cursor_x
    };

    (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
}

/// Owns the persistent system tray icon for the lifetime of the host.
pub struct TrayHandle {
    rx: Receiver<TrayAction>,
    wake_ctx: Arc<Mutex<Option<egui::Context>>>,
    wake_signal: Arc<(StdMutex<bool>, Condvar)>,
    #[cfg(windows)]
    inner: Option<imp::TrayOwner>,
}

impl TrayHandle {
    pub fn start(shared: SharedControl) -> Self {
        let (tx, rx) = mpsc::channel();
        let wake_ctx = Arc::new(Mutex::new(None));
        let wake_signal = Arc::new((StdMutex::new(false), Condvar::new()));
        #[cfg(windows)]
        let inner = imp::start(shared, tx, Arc::clone(&wake_ctx), Arc::clone(&wake_signal));
        #[cfg(not(windows))]
        let _ = (shared, tx);
        Self {
            rx,
            wake_ctx,
            wake_signal,
            #[cfg(windows)]
            inner,
        }
    }

    /// Connects the egui context once the GUI window exists so tray actions
    /// wake the event loop immediately.
    pub fn attach_egui(&self, ctx: &egui::Context) {
        *self.wake_ctx.lock() = Some(ctx.clone());
    }

    /// Blocks up to `timeout`, waking early when a tray action arrives.
    pub fn wait_timeout(&self, timeout: Duration) {
        let (lock, condvar) = &*self.wake_signal;
        let Ok(mut notified) = lock.lock() else {
            return;
        };
        if !*notified {
            if let Ok((guard, _)) = condvar.wait_timeout(notified, timeout) {
                notified = guard;
            } else {
                return;
            }
        }
        *notified = false;
    }

    pub fn try_recv(&self) -> Option<TrayAction> {
        self.rx.try_recv().ok()
    }

    pub fn close(#[cfg_attr(not(windows), allow(unused_mut))] mut self) {
        #[cfg(windows)]
        if let Some(inner) = self.inner.take() {
            inner.close();
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(inner) = self.inner.take() {
            inner.close();
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Condvar, Mutex as StdMutex};

    use eframe::egui::{self, Color32};
    use parking_lot::Mutex;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{
        COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWCP_ROUND,
        DWMWINDOWATTRIBUTE,
    };
    use windows::Win32::Graphics::Gdi::{
        AddFontMemResourceEx, BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
        CreateFontW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse,
        EndPaint, FillRect, GetMonitorInfoW, InvalidateRect, MonitorFromPoint,
        RemoveFontMemResourceEx, RoundRect, SelectObject, SetBkMode, SetTextColor,
        CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_LEFT,
        DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD, HFONT,
        MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_TT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY,
        TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_UP,
    };
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION,
        NIN_SELECT, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetClientRect, GetCursorPos, GetMessageW, LoadCursorW, LoadIconW, PostMessageW,
        PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetWindowPos,
        ShowWindow, TranslateMessage, HWND_TOPMOST, IDC_ARROW, IDI_APPLICATION, MSG,
        SWP_NOACTIVATE, SW_HIDE, SW_SHOW, WA_INACTIVE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE,
        WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_KILLFOCUS,
        WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WNDCLASSW,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    use super::{
        place_popup, Bounds, EntryKind, MenuEntry, MenuModel, StatusTone, TrayAction, TraySnapshot,
    };
    use crate::control::SharedControl;
    use crate::gui::theme;

    const TRAY_CALLBACK: u32 = WM_APP + 10;
    const POPUP_CLOSE_MSG: u32 = WM_APP + 11;
    const NIN_KEYSELECT_MSG: u32 = NIN_SELECT | 1;
    const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
    const DWMWA_WINDOW_CORNER_RADIUS: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(33);
    const TRAY_ICON_ID: u32 = 2;

    const LOGICAL_WIDTH: i32 = 252;
    const OUTER_PAD: i32 = 6;
    const HEADER_H: i32 = 48;
    const SECTION_H: i32 = 22;
    const ITEM_H: i32 = 34;
    const DIVIDER_H: i32 = 9;

    pub(crate) struct TrayOwner {
        tray_hwnd: Arc<AtomicIsize>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl TrayOwner {
        pub(crate) fn close(mut self) {
            self.shutdown();
        }

        fn shutdown(&mut self) {
            let raw = self.tray_hwnd.swap(0, Ordering::SeqCst);
            if raw != 0 {
                let hwnd = HWND(raw as _);
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(thread) = self.thread.take() {
                if thread.thread().id() != std::thread::current().id() {
                    let _ = thread.join();
                }
            }
        }
    }

    impl Drop for TrayOwner {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    struct TrayState {
        wake_ctx: Arc<Mutex<Option<egui::Context>>>,
        wake_signal: Arc<(StdMutex<bool>, Condvar)>,
        shared: SharedControl,
        tx: Sender<TrayAction>,
        tray_hwnd: Arc<AtomicIsize>,
        popup_hwnd: HWND,
        taskbar_created_msg: u32,
        font_handles: Vec<windows::Win32::Foundation::HANDLE>,
        popup: Mutex<PopupState>,
        last_popup_at: Mutex<Option<std::time::Instant>>,
    }

    struct PopupState {
        rows: Vec<RowLayout>,
        hovered: Option<usize>,
        tracking_leave: bool,
        dpi: u32,
        width: i32,
        height: i32,
    }

    #[derive(Clone)]
    struct RowLayout {
        entry: MenuEntry,
        rect: RECT,
    }

    pub(crate) fn start(
        shared: SharedControl,
        tx: Sender<TrayAction>,
        wake_ctx: Arc<Mutex<Option<egui::Context>>>,
        wake_signal: Arc<(StdMutex<bool>, Condvar)>,
    ) -> Option<TrayOwner> {
        let tray_hwnd = Arc::new(AtomicIsize::new(0));
        let hwnd_slot = Arc::clone(&tray_hwnd);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("tray-icon".into())
            .spawn(move || {
                if let Err(error) =
                    unsafe { run(shared, tx, wake_ctx, wake_signal, hwnd_slot, ready_tx) }
                {
                    tracing::warn!(%error, "Could not start the system tray icon");
                }
            });
        let thread = match spawned {
            Ok(thread) => thread,
            Err(error) => {
                tracing::warn!(%error, "Could not spawn system tray thread");
                return None;
            }
        };
        let _ = ready_rx.recv_timeout(std::time::Duration::from_secs(2));
        Some(TrayOwner {
            tray_hwnd,
            thread: Some(thread),
        })
    }

    fn colorref(c: Color32) -> COLORREF {
        COLORREF(u32::from(c.r()) | (u32::from(c.g()) << 8) | (u32::from(c.b()) << 16))
    }

    fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        }
    }

    fn copy_wide(target: &mut [u16], text: &str) {
        let wide: Vec<u16> = text.encode_utf16().take(target.len() - 1).collect();
        target[..wide.len()].copy_from_slice(&wide);
        target[wide.len()] = 0;
    }

    fn load_embedded_fonts() -> Vec<windows::Win32::Foundation::HANDLE> {
        let mut handles = Vec::new();
        for bytes in [
            include_bytes!("../../assets/fonts/Geist-Regular.ttf").as_slice(),
            include_bytes!("../../assets/fonts/Geist-Medium.ttf").as_slice(),
            include_bytes!("../../assets/fonts/Geist-SemiBold.ttf").as_slice(),
        ] {
            let count = 0u32;
            let handle = unsafe {
                AddFontMemResourceEx(
                    bytes.as_ptr() as *const c_void,
                    bytes.len() as u32,
                    None,
                    &count,
                )
            };
            if !handle.is_invalid() {
                handles.push(handle);
            }
        }
        handles
    }

    unsafe fn add_tray_icon(hwnd: HWND, instance: HINSTANCE) -> bool {
        let icon = LoadIconW(instance, PCWSTR(1 as _))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default();
        let mut data = icon_data(hwnd);
        data.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
        data.uCallbackMessage = TRAY_CALLBACK;
        data.hIcon = icon;
        copy_wide(&mut data.szTip, "EternalMonitor");
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
            return false;
        }
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
        true
    }

    unsafe fn run(
        shared: SharedControl,
        tx: Sender<TrayAction>,
        wake_ctx: Arc<Mutex<Option<egui::Context>>>,
        wake_signal: Arc<(StdMutex<bool>, Condvar)>,
        tray_hwnd_slot: Arc<AtomicIsize>,
        ready_tx: Sender<()>,
    ) -> windows::core::Result<()> {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let tray_class = w!("EternalMonitorTrayIcon");
        let popup_class = w!("EternalMonitorTrayPopup");

        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: instance,
            lpszClassName: tray_class,
            ..Default::default()
        });
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(popup_wnd_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: popup_class,
            ..Default::default()
        });

        let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        let font_handles = load_embedded_fonts();

        let state = Box::new(TrayState {
            wake_ctx,
            wake_signal,
            shared,
            tx,
            tray_hwnd: Arc::clone(&tray_hwnd_slot),
            popup_hwnd: HWND::default(),
            taskbar_created_msg,
            font_handles,
            popup: Mutex::new(PopupState {
                rows: Vec::new(),
                hovered: None,
                tracking_leave: false,
                dpi: 96,
                width: LOGICAL_WIDTH,
                height: 280,
            }),
            last_popup_at: Mutex::new(None),
        });
        let state_ptr = Box::into_raw(state);

        let tray_hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            tray_class,
            w!("EternalMonitor Tray"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            instance,
            Some(state_ptr as *const c_void),
        )?;

        let popup_hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            popup_class,
            w!("EternalMonitor Menu"),
            WS_POPUP,
            0,
            0,
            LOGICAL_WIDTH,
            280,
            None,
            None,
            instance,
            Some(state_ptr as *const c_void),
        )?;

        (*state_ptr).popup_hwnd = popup_hwnd;
        apply_dark_dwm_frame(popup_hwnd);

        if !add_tray_icon(tray_hwnd, instance) {
            tracing::warn!("Shell_NotifyIconW(NIM_ADD) failed");
        }
        tray_hwnd_slot.store(tray_hwnd.0 as isize, Ordering::SeqCst);
        let _ = ready_tx.send(());

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        // Clean up state after message loop exits.
        let boxed = Box::from_raw(state_ptr);
        for handle in &boxed.font_handles {
            let _ = RemoveFontMemResourceEx(*handle);
        }
        Ok(())
    }

    unsafe fn apply_dark_dwm_frame(hwnd: HWND) {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let corner = DWMWCP_ROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_RADIUS,
            &corner as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let border = colorref(theme::BORDER_STRONG).0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }

    fn scale_px(logical: i32, dpi: u32) -> i32 {
        ((logical as f32) * (dpi as f32) / 96.0).round() as i32
    }

    unsafe fn window_dpi(hwnd: HWND) -> u32 {
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
        if dpi == 0 {
            96
        } else {
            dpi
        }
    }

    unsafe fn build_popup_layout(state: &TrayState) {
        let snap = TraySnapshot::take(&state.shared);
        let model = MenuModel::from_snapshot(&snap);
        let dpi = window_dpi(state.popup_hwnd);
        let s = |v: i32| scale_px(v, dpi);
        let pad = s(OUTER_PAD);
        let width = s(LOGICAL_WIDTH);

        let mut y = pad;
        let mut rows = Vec::with_capacity(model.entries.len());
        for entry in model.entries {
            let h = match entry.kind {
                EntryKind::Header => s(HEADER_H),
                EntryKind::Section => s(SECTION_H),
                EntryKind::Action(_) => s(ITEM_H),
                EntryKind::Divider => s(DIVIDER_H),
            };
            let rect = RECT {
                left: pad,
                top: y,
                right: width - pad,
                bottom: y + h,
            };
            y += h;
            rows.push(RowLayout { entry, rect });
        }
        let height = y + pad;

        let mut popup = state.popup.lock();
        popup.rows = rows;
        popup.hovered = None;
        popup.tracking_leave = false;
        popup.dpi = dpi;
        popup.width = width;
        popup.height = height;
    }

    unsafe fn show_popup(state: &TrayState) {
        {
            let mut last = state.last_popup_at.lock();
            let now = std::time::Instant::now();
            if last.is_some_and(|t| now.duration_since(t) < std::time::Duration::from_millis(150)) {
                return;
            }
            *last = Some(now);
        }
        build_popup_layout(state);
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_err() {
            return;
        }
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if GetMonitorInfoW(monitor, &mut info).as_bool() {
            Bounds {
                left: info.rcWork.left,
                top: info.rcWork.top,
                right: info.rcWork.right,
                bottom: info.rcWork.bottom,
            }
        } else {
            Bounds {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };

        let (width, height, dpi) = {
            let popup = state.popup.lock();
            (popup.width, popup.height, popup.dpi)
        };
        let (x, y) = place_popup(cursor.x, cursor.y, width, height, work, scale_px(6, dpi));

        let _ = SetWindowPos(
            state.popup_hwnd,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE,
        );
        let _ = ShowWindow(state.popup_hwnd, SW_SHOW);
        let _ = SetForegroundWindow(state.popup_hwnd);
        let _ = InvalidateRect(state.popup_hwnd, None, false);
    }

    unsafe fn hide_popup(state: &TrayState) {
        let _ = ShowWindow(state.popup_hwnd, SW_HIDE);
        let mut popup = state.popup.lock();
        popup.hovered = None;
        popup.tracking_leave = false;
    }

    fn dispatch(state: &TrayState, action: TrayAction) {
        if action == TrayAction::Open {
            unsafe {
                let _ = AllowSetForegroundWindow(std::process::id());
            }
        }
        let _ = state.tx.send(action);
        if let Ok(mut notified) = state.wake_signal.0.lock() {
            *notified = true;
            state.wake_signal.1.notify_all();
        }
        if let Some(ctx) = state.wake_ctx.lock().as_ref() {
            ctx.request_repaint();
        }
    }

    unsafe fn state_from_hwnd<'a>(hwnd: HWND) -> Option<&'a TrayState> {
        let ptr = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        ) as *const TrayState;
        ptr.as_ref()
    }

    unsafe fn store_create_param(hwnd: HWND, lparam: LPARAM) {
        let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            cs.lpCreateParams as isize,
        );
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == windows::Win32::UI::WindowsAndMessaging::WM_NCCREATE {
            store_create_param(hwnd, lparam);
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        let Some(state) = state_from_hwnd(hwnd) else {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        };

        if state.taskbar_created_msg != 0 && message == state.taskbar_created_msg {
            if let Ok(module) = GetModuleHandleW(None) {
                let _ = add_tray_icon(hwnd, module.into());
            }
            return LRESULT(0);
        }

        match message {
            TRAY_CALLBACK => {
                let event = (lparam.0 & 0xFFFF) as u32;
                match event {
                    NIN_SELECT | NIN_KEYSELECT_MSG | WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        hide_popup(state);
                        dispatch(state, TrayAction::Open);
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        show_popup(state);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(state.popup_hwnd);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                state.tray_hwnd.store(0, Ordering::SeqCst);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }

    unsafe fn make_font(height: i32, weight: i32) -> HFONT {
        let mut face = [0u16; 32];
        let name: Vec<u16> = "Geist".encode_utf16().collect();
        let len = name.len().min(31);
        face[..len].copy_from_slice(&name[..len]);
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_TT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    }

    unsafe fn paint_popup(hwnd: HWND, state: &TrayState) {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let w = (client.right - client.left).max(1);
        let h = (client.bottom - client.top).max(1);

        let mem_dc = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old_bmp = SelectObject(mem_dc, bmp);

        let popup = state.popup.lock().clone_for_paint();
        let s = |v: i32| scale_px(v, popup.dpi);

        // Background + 1px border (covers Windows 10 where DWM border color isn't supported).
        let bg_brush = CreateSolidBrush(colorref(theme::SURFACE_RAISED));
        FillRect(mem_dc, &client, bg_brush);
        let _ = DeleteObject(bg_brush);

        let border_pen = CreatePen(PS_SOLID, 1, colorref(theme::BORDER_STRONG));
        let null_brush = CreateSolidBrush(colorref(theme::SURFACE_RAISED));
        let old_pen = SelectObject(mem_dc, border_pen);
        let old_brush = SelectObject(mem_dc, null_brush);
        let _ = windows::Win32::Graphics::Gdi::Rectangle(mem_dc, 0, 0, w, h);
        SelectObject(mem_dc, old_brush);
        SelectObject(mem_dc, old_pen);
        let _ = DeleteObject(border_pen);
        let _ = DeleteObject(null_brush);

        let font_title = make_font(-s(13), FW_SEMIBOLD.0 as i32);
        let font_item = make_font(-s(13), FW_MEDIUM.0 as i32);
        let font_muted = make_font(-s(11), FW_NORMAL.0 as i32);
        let font_section = make_font(-s(10), FW_SEMIBOLD.0 as i32);
        let old_font = SelectObject(mem_dc, font_item);

        let _ = SetBkMode(mem_dc, TRANSPARENT);
        let hover_brush = CreateSolidBrush(colorref(theme::SURFACE_HOVER));
        let header_brush = CreateSolidBrush(colorref(theme::SURFACE));
        let divider_brush = CreateSolidBrush(colorref(theme::BORDER));
        let hover_pen = CreatePen(PS_SOLID, 1, colorref(theme::BORDER));
        let header_pen = CreatePen(PS_SOLID, 1, colorref(theme::BORDER));

        for (idx, row) in popup.rows.iter().enumerate() {
            let r = row.rect;
            match row.entry.kind {
                EntryKind::Header => {
                    let old_p = SelectObject(mem_dc, header_pen);
                    let old_b = SelectObject(mem_dc, header_brush);
                    let radius = s(8);
                    let _ = RoundRect(mem_dc, r.left, r.top, r.right, r.bottom, radius, radius);
                    SelectObject(mem_dc, old_b);
                    SelectObject(mem_dc, old_p);

                    let dot_color = match row.entry.tone.unwrap_or(StatusTone::Stopped) {
                        StatusTone::Live | StatusTone::Ready => theme::ACCENT,
                        StatusTone::Paused => theme::WARNING,
                        StatusTone::Stopped => theme::TEXT_FAINT,
                    };
                    let dot_r = s(4);
                    let dot_cx = r.left + s(15);
                    let dot_cy = r.top + (r.bottom - r.top) / 2;
                    let dot_brush = CreateSolidBrush(colorref(dot_color));
                    let dot_pen = CreatePen(PS_SOLID, 1, colorref(dot_color));
                    let old_p = SelectObject(mem_dc, dot_pen);
                    let old_b = SelectObject(mem_dc, dot_brush);
                    let _ = Ellipse(
                        mem_dc,
                        dot_cx - dot_r,
                        dot_cy - dot_r,
                        dot_cx + dot_r,
                        dot_cy + dot_r,
                    );
                    SelectObject(mem_dc, old_b);
                    SelectObject(mem_dc, old_p);
                    let _ = DeleteObject(dot_brush);
                    let _ = DeleteObject(dot_pen);

                    let text_left = r.left + s(28);
                    let mut title_rect = RECT {
                        left: text_left,
                        top: r.top + s(6),
                        right: r.right - s(10),
                        bottom: r.top + s(24),
                    };
                    SelectObject(mem_dc, font_title);
                    SetTextColor(mem_dc, colorref(theme::TEXT));
                    let mut title_w: Vec<u16> = row.entry.label.encode_utf16().collect();
                    let _ = DrawTextW(
                        mem_dc,
                        &mut title_w,
                        &mut title_rect,
                        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
                    );

                    if let Some(sub) = &row.entry.subtitle {
                        let mut sub_rect = RECT {
                            left: text_left,
                            top: r.top + s(24),
                            right: r.right - s(10),
                            bottom: r.bottom - s(6),
                        };
                        SelectObject(mem_dc, font_muted);
                        SetTextColor(mem_dc, colorref(theme::TEXT_MUTED));
                        let mut sub_w: Vec<u16> = sub.encode_utf16().collect();
                        let _ = DrawTextW(
                            mem_dc,
                            &mut sub_w,
                            &mut sub_rect,
                            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
                        );
                    }
                }
                EntryKind::Section => {
                    let mut sec_rect = RECT {
                        left: r.left + s(10),
                        top: r.top + s(4),
                        right: r.right - s(8),
                        bottom: r.bottom,
                    };
                    SelectObject(mem_dc, font_section);
                    SetTextColor(mem_dc, colorref(theme::TEXT_FAINT));
                    let mut sec_w: Vec<u16> = row.entry.label.encode_utf16().collect();
                    let _ = DrawTextW(
                        mem_dc,
                        &mut sec_w,
                        &mut sec_rect,
                        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
                    );
                }
                EntryKind::Divider => {
                    let mid = (r.top + r.bottom) / 2;
                    let line = RECT {
                        left: r.left + s(6),
                        top: mid,
                        right: r.right - s(6),
                        bottom: mid + 1,
                    };
                    FillRect(mem_dc, &line, divider_brush);
                }
                EntryKind::Action(_) => {
                    let is_hovered = popup.hovered == Some(idx);
                    if is_hovered {
                        let old_p = SelectObject(mem_dc, hover_pen);
                        let old_b = SelectObject(mem_dc, hover_brush);
                        let radius = s(8);
                        let _ = RoundRect(mem_dc, r.left, r.top, r.right, r.bottom, radius, radius);
                        SelectObject(mem_dc, old_b);
                        SelectObject(mem_dc, old_p);
                    }

                    // Indicator dot on the left (active display mode, Start accent, or subtle danger dot).
                    let indicator = if row.entry.active || row.entry.accent {
                        Some(theme::ACCENT)
                    } else if row.entry.danger && is_hovered {
                        Some(theme::DANGER)
                    } else {
                        None
                    };
                    if let Some(dot_color) = indicator {
                        let dot_r = s(3);
                        let cx = r.left + s(14);
                        let cy = (r.top + r.bottom) / 2;
                        let dot_brush = CreateSolidBrush(colorref(dot_color));
                        let dot_pen = CreatePen(PS_SOLID, 1, colorref(dot_color));
                        let old_p = SelectObject(mem_dc, dot_pen);
                        let old_b = SelectObject(mem_dc, dot_brush);
                        let _ = Ellipse(mem_dc, cx - dot_r, cy - dot_r, cx + dot_r, cy + dot_r);
                        SelectObject(mem_dc, old_b);
                        SelectObject(mem_dc, old_p);
                        let _ = DeleteObject(dot_brush);
                        let _ = DeleteObject(dot_pen);
                    }

                    let text_color = if row.entry.danger && is_hovered {
                        theme::DANGER
                    } else if row.entry.active || is_hovered {
                        theme::TEXT
                    } else {
                        theme::TEXT_MUTED
                    };
                    let mut text_rect = RECT {
                        left: r.left + s(26),
                        top: r.top,
                        right: r.right - s(10),
                        bottom: r.bottom,
                    };
                    SelectObject(mem_dc, font_item);
                    SetTextColor(mem_dc, colorref(text_color));
                    let mut text_w: Vec<u16> = row.entry.label.encode_utf16().collect();
                    let _ = DrawTextW(
                        mem_dc,
                        &mut text_w,
                        &mut text_rect,
                        DT_LEFT | DT_SINGLELINE | DT_VCENTER,
                    );
                }
            }
        }

        let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);

        let _ = DeleteObject(hover_brush);
        let _ = DeleteObject(header_brush);
        let _ = DeleteObject(divider_brush);
        let _ = DeleteObject(hover_pen);
        let _ = DeleteObject(header_pen);
        SelectObject(mem_dc, old_font);
        let _ = DeleteObject(font_title);
        let _ = DeleteObject(font_item);
        let _ = DeleteObject(font_muted);
        let _ = DeleteObject(font_section);
        SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
        let _ = EndPaint(hwnd, &ps);
    }

    struct PaintPopup {
        rows: Vec<RowLayout>,
        hovered: Option<usize>,
        dpi: u32,
    }

    impl PopupState {
        fn clone_for_paint(&self) -> PaintPopup {
            PaintPopup {
                rows: self.rows.clone(),
                hovered: self.hovered,
                dpi: self.dpi,
            }
        }

        fn hit_test(&self, x: i32, y: i32) -> Option<usize> {
            self.rows.iter().position(|row| {
                matches!(row.entry.kind, EntryKind::Action(_))
                    && x >= row.rect.left
                    && x < row.rect.right
                    && y >= row.rect.top
                    && y < row.rect.bottom
            })
        }

        fn step_hover(&mut self, forward: bool) -> bool {
            let indices: Vec<usize> = self
                .rows
                .iter()
                .enumerate()
                .filter_map(|(i, row)| matches!(row.entry.kind, EntryKind::Action(_)).then_some(i))
                .collect();
            if indices.is_empty() {
                return false;
            }
            let next = match self
                .hovered
                .and_then(|h| indices.iter().position(|&i| i == h))
            {
                Some(pos) => {
                    if forward {
                        indices[(pos + 1) % indices.len()]
                    } else {
                        indices[(pos + indices.len() - 1) % indices.len()]
                    }
                }
                None => {
                    if forward {
                        indices[0]
                    } else {
                        *indices.last().unwrap()
                    }
                }
            };
            let changed = self.hovered != Some(next);
            self.hovered = Some(next);
            changed
        }
    }

    unsafe extern "system" fn popup_wnd_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == windows::Win32::UI::WindowsAndMessaging::WM_NCCREATE {
            store_create_param(hwnd, lparam);
            return DefWindowProcW(hwnd, message, wparam, lparam);
        }
        let Some(state) = state_from_hwnd(hwnd) else {
            return DefWindowProcW(hwnd, message, wparam, lparam);
        };

        match message {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                paint_popup(hwnd, state);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let mut popup = state.popup.lock();
                if !popup.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut tme).is_ok() {
                        popup.tracking_leave = true;
                    }
                }
                let hit = popup.hit_test(x, y);
                if popup.hovered != hit {
                    popup.hovered = hit;
                    drop(popup);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE_MSG => {
                let mut popup = state.popup.lock();
                popup.tracking_leave = false;
                if popup.hovered.take().is_some() {
                    drop(popup);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let action = {
                    let popup = state.popup.lock();
                    popup
                        .hit_test(x, y)
                        .and_then(|idx| match popup.rows[idx].entry.kind {
                            EntryKind::Action(action) => Some(action),
                            _ => None,
                        })
                };
                hide_popup(state);
                if let Some(action) = action {
                    dispatch(state, action);
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let key = wparam.0 as u16;
                if key == VK_ESCAPE.0 {
                    hide_popup(state);
                } else if key == VK_DOWN.0 || key == VK_UP.0 {
                    let changed = state.popup.lock().step_hover(key == VK_DOWN.0);
                    if changed {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                } else if key == VK_RETURN.0 || key == VK_SPACE.0 {
                    let action = {
                        let popup = state.popup.lock();
                        popup
                            .hovered
                            .and_then(|idx| match popup.rows.get(idx)?.entry.kind {
                                EntryKind::Action(action) => Some(action),
                                _ => None,
                            })
                    };
                    hide_popup(state);
                    if let Some(action) = action {
                        dispatch(state, action);
                    }
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    let _ = PostMessageW(hwnd, POPUP_CLOSE_MSG, WPARAM(0), LPARAM(0));
                }
                LRESULT(0)
            }
            WM_KILLFOCUS | POPUP_CLOSE_MSG => {
                hide_popup(state);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(running: bool, second_screen: bool, client: Option<&str>) -> TraySnapshot {
        TraySnapshot {
            pipeline_running: running,
            waiting_for_port: false,
            second_screen,
            client_name: client.map(str::to_string),
            capture_blocked: false,
        }
    }

    #[test]
    fn menu_reflects_extend_mirror_and_stream_controls() {
        let running_mirror = MenuModel::from_snapshot(&snapshot(true, false, Some("iPad Pro")));
        let actions: Vec<_> = running_mirror
            .entries
            .iter()
            .filter_map(|e| match e.kind {
                EntryKind::Action(a) => Some((a, e.active)),
                _ => None,
            })
            .collect();
        assert_eq!(
            actions,
            vec![
                (TrayAction::Open, false),
                (TrayAction::SetMirror, true),
                (TrayAction::SetExtend, false),
                (TrayAction::RestartStream, false),
                (TrayAction::StopStream, false),
                (TrayAction::Quit, false),
            ]
        );

        let stopped_extend = MenuModel::from_snapshot(&snapshot(false, true, None));
        let actions: Vec<_> = stopped_extend
            .entries
            .iter()
            .filter_map(|e| match e.kind {
                EntryKind::Action(a) => Some((a, e.active)),
                _ => None,
            })
            .collect();
        assert_eq!(
            actions,
            vec![
                (TrayAction::Open, false),
                (TrayAction::SetMirror, false),
                (TrayAction::SetExtend, true),
                (TrayAction::StartStream, false),
                (TrayAction::Quit, false),
            ]
        );
    }

    #[test]
    fn popup_placement_stays_inside_monitor_work_area() {
        let work = Bounds {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        // Bottom-right taskbar tray click should open above and left of cursor, clamped inside work area.
        let (x, y) = place_popup(1880, 1020, 252, 280, work, 6);
        assert!(x >= work.left + 6 && x + 252 <= work.right - 6, "x={x}");
        assert!(y >= work.top + 6 && y + 280 <= work.bottom - 6, "y={y}");
        assert!(
            y < 1020,
            "expected popup above cursor near bottom edge, y={y}"
        );

        // Top-left click should open cleanly inside bounds.
        let (x, y) = place_popup(10, 10, 252, 280, work, 6);
        assert_eq!((x, y), (10, 10));
    }
}
