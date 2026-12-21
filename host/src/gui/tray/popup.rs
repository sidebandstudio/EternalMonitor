//! A short-lived popup on the host window's own thread. Its buttons are
//! Windows controls with real names, focus and keyboard activation. The
//! hidden host is allowed to stay minimized while the menu is open.
use super::menu::{place_popup, Bounds, Button, TrayAction, TraySnapshot};
use crate::i18n;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use windows::core::{w, Error, Result, HSTRING};
use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

#[path = "paint.rs"]
mod paint;

pub(super) enum Event {
    Show(WPARAM),
    Act(TrayAction),
}

thread_local! {
    static EVENTS: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
    static WAKE: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static ACTIVE: RefCell<Option<Rc<Panel>>> = const { RefCell::new(None) };
}

// Never keep a thread-local borrow across a call into Windows. Creating,
// activating or destroying a window can synchronously dispatch more messages.
pub(super) fn install_waker(wake: impl Fn() + 'static) {
    WAKE.replace(Some(Box::new(wake)));
}

pub(super) fn queue(event: Event) {
    EVENTS.with_borrow_mut(|events| events.push_back(event));
    WAKE.with_borrow(|wake| {
        if let Some(wake) = wake {
            wake()
        }
    });
}

pub(super) fn next() -> Option<Event> {
    EVENTS.with_borrow_mut(VecDeque::pop_front)
}

pub(super) fn shutdown() {
    close();
    WAKE.take();
    EVENTS.take();
}

fn current() -> Option<Rc<Panel>> {
    ACTIVE.with_borrow(Clone::clone)
}

pub(super) fn is_open() -> bool {
    current().is_some()
}

pub(super) fn close() {
    if let Some(panel) = current() {
        unsafe {
            let _ = DestroyWindow(panel.hwnd);
        }
    }
}

pub(super) fn update(view: TraySnapshot) {
    let Some(panel) = current() else { return };
    if *panel.view.borrow() == view {
        return;
    }
    let old = panel.view.replace(view.clone());
    unsafe {
        if old.window_name() != view.window_name() {
            let _ = SetWindowTextW(panel.hwnd, &HSTRING::from(view.window_name()));
        }
        for button in Button::ALL {
            if let Ok(child) = GetDlgItem(panel.hwnd, button.id()) {
                if old.caption(button) != view.caption(button) {
                    let _ = SetWindowTextW(child, &HSTRING::from(view.caption(button)));
                }
                let enabled = view.action(button).is_some();
                if old.action(button).is_some() != enabled {
                    if !enabled && GetFocus() == child {
                        panel.navigate(button, true);
                    }
                    let _ = EnableWindow(child, enabled);
                }
                let _ = InvalidateRect(child, None, false);
            }
        }
        let _ = InvalidateRect(panel.hwnd, None, false);
    }
}

const HEIGHT: i32 = 324;
const CLASS: windows::core::PCWSTR = w!("EternalMonitor.QuickControls");

struct Panel {
    hwnd: HWND,
    view: RefCell<TraySnapshot>,
    hot: Cell<HWND>,
    width: i32,
    dpi: u32,
    rtl: bool,
    fonts: Vec<HANDLE>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        for font in self.fonts.drain(..) {
            unsafe {
                let _ = RemoveFontMemResourceEx(font);
            }
        }
    }
}

impl Button {
    fn id(self) -> i32 {
        self as i32 + 1
    }

    fn from_id(id: usize) -> Option<Self> {
        Self::ALL.get(id.checked_sub(1)?).copied()
    }
}

impl Panel {
    fn px(&self, v: i32) -> i32 {
        ((v as f32 * self.dpi as f32) / 96.0).round() as i32
    }

    fn bounds(&self, button: Button) -> RECT {
        let w = self.width;
        let half = (w - 42) / 2;
        let (x, y, width, height) = match button {
            Button::Open => (w - 106, 9, 96, 34),
            Button::Power => (w - 105, 73, 89, 35),
            Button::Mirror => (16, 129, half, 94),
            Button::Extend => (w - 16 - half, 129, half, 94),
            Button::Restart => (8, 282, w / 2 + 8, 34),
            Button::Quit => (w - 121, 282, 113, 34),
        };
        let x = if self.rtl { w - x - width } else { x };
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + width),
            bottom: self.px(y + height),
        }
    }

    unsafe fn navigate(&self, from: Button, forward: bool) {
        let n = Button::ALL.len();
        for i in 1..=n {
            let next = Button::ALL[(from as usize + if forward { i } else { n - i }) % n];
            if self.view.borrow().action(next).is_some() {
                if let Ok(child) = GetDlgItem(self.hwnd, next.id()) {
                    let _ = SetFocus(child);
                    break;
                }
            }
        }
    }

    unsafe fn add_buttons(&self, instance: HINSTANCE) -> Result<()> {
        for button in Button::ALL {
            let r = self.bounds(button);
            let title = HSTRING::from(self.view.borrow().caption(button));
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("BUTTON"),
                &title,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                self.hwnd,
                HMENU(button.id() as usize as _),
                instance,
                None,
            )?;
            if !SetWindowSubclass(hwnd, Some(button_proc), button.id() as usize, 0).as_bool() {
                return Err(Error::from_win32());
            }
            let enabled = self.view.borrow().action(button).is_some();
            let _ = EnableWindow(hwnd, enabled);
        }
        Ok(())
    }
}

pub(super) fn high_contrast() -> bool {
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    let mut setting = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            setting.cbSize,
            Some((&raw mut setting).cast()),
            Default::default(),
        )
        .is_ok()
            && setting.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0
    }
}

// Keep every command available in the user's system colors and on displays
// that don't have enough usable space for the illustrated panel.
pub(super) unsafe fn system_menu(hwnd: HWND, location: WPARAM, view: &TraySnapshot) -> Result<()> {
    let menu = CreatePopupMenu()?;
    let result = (|| -> Result<usize> {
        for button in Button::ALL {
            if matches!(button, Button::Power | Button::Mirror | Button::Quit) {
                AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            }
            let mut style = MF_STRING;
            if view.action(button).is_none() {
                style |= MF_GRAYED;
            }
            if !view.tablet && button == view.checked_mode() {
                style |= MF_CHECKED;
            }
            let label = match button {
                Button::Open => i18n::tr("Open EternalMonitor"),
                Button::Quit => i18n::tr("Quit EternalMonitor"),
                _ => view.caption(button),
            };
            let text = HSTRING::from(i18n::logical(label).unwrap_or(label));
            AppendMenuW(menu, style, button.id() as usize, &text)?;
        }
        let point = anchor(location)?;
        let mut flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        if i18n::is_rtl() {
            flags |= TPM_LAYOUTRTL;
        }
        let _ = SetForegroundWindow(hwnd);
        let choice = TrackPopupMenu(menu, flags, point.x, point.y, 0, hwnd, None).0 as usize;
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        Ok(choice)
    })();
    let _ = DestroyMenu(menu);
    if let Some(action) = Button::from_id(result?).and_then(|b| view.action(b)) {
        queue(Event::Act(action));
    }
    Ok(())
}

unsafe fn anchor(location: WPARAM) -> Result<POINT> {
    let mut point = POINT {
        x: location.0 as i16 as i32,
        y: (location.0 >> 16) as i16 as i32,
    };
    if point.x == -1 && point.y == -1 {
        GetCursorPos(&mut point)?;
    }
    Ok(point)
}

pub(super) fn show(location: WPARAM, view: TraySnapshot) -> Result<()> {
    close();
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: CLASS,
            lpfnWndProc: Some(window_proc),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            style: CS_DROPSHADOW,
            ..Default::default()
        };
        // A second opening uses the class already registered by this process.
        let _ = RegisterClassW(&class);
        let point = anchor(location)?;
        let mut monitor = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(
            MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        )
        .as_bool()
        {
            return Err(Error::from_win32());
        }
        // A popup owned by a minimized window is itself hidden by Windows.
        // Start unowned and invisible at the actual tray icon, so its DPI is
        // correct even when the host window lives on another display.
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS,
            &HSTRING::from(view.window_name()),
            WS_POPUP | WS_CLIPCHILDREN,
            point.x,
            point.y,
            1,
            1,
            None,
            None,
            instance,
            None,
        )?;
        let dpi = GetDpiForWindow(hwnd).max(96);
        let panel = Rc::new(Panel {
            hwnd,
            view: RefCell::new(view),
            hot: Cell::new(HWND::default()),
            dpi,
            width: if i18n::active() == i18n::Lang::En {
                334
            } else {
                388
            },
            rtl: i18n::is_rtl(),
            fonts: paint::load_fonts(),
        });
        ACTIVE.replace(Some(panel.clone()));
        let w = panel.px(panel.width);
        let h = panel.px(HEIGHT);
        let work = monitor.rcWork;
        let bounds = Bounds {
            left: work.left,
            top: work.top,
            right: work.right,
            bottom: work.bottom,
        };
        let margin = panel.px(6);
        let (x, y) = place_popup(point.x, point.y, w, h, bounds, margin);
        let result = (|| {
            if w + 2 * margin > work.right - work.left || h + 2 * margin > work.bottom - work.top {
                return Err(Error::new(
                    windows::core::HRESULT(0x80070057u32 as i32),
                    "Tray controls exceed work area",
                ));
            }
            paint::frame(hwnd);
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE)?;
            panel.add_buttons(instance)?;
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(GetDlgItem(hwnd, Button::Open.id())?);
            Ok(())
        })();
        if result.is_err() {
            close();
        }
        result
    }
}

unsafe extern "system" fn button_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let _ = RemoveWindowSubclass(hwnd, Some(button_proc), id);
    } else if let (Some(panel), Some(button)) = (current(), Button::from_id(id)) {
        match msg {
            WM_KEYDOWN => {
                let key = VIRTUAL_KEY(w.0 as u16);
                match key {
                    VK_ESCAPE => {
                        close();
                        return LRESULT(0);
                    }
                    VK_RETURN => {
                        let _ = SendMessageW(hwnd, BM_CLICK, WPARAM(0), LPARAM(0));
                        return LRESULT(0);
                    }
                    VK_TAB | VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN => {
                        let forward = match key {
                            VK_TAB => GetKeyState(VK_SHIFT.0 as i32) >= 0,
                            VK_LEFT => panel.rtl,
                            VK_RIGHT => !panel.rtl,
                            _ => key == VK_DOWN,
                        };
                        panel.navigate(button, forward);
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
            WM_MOUSEMOVE if panel.hot.get() != hwnd => {
                panel.hot.set(hwnd);
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    ..Default::default()
                });
                let _ = InvalidateRect(hwnd, None, false);
            }
            WM_MOUSELEAVE => {
                if panel.hot.get() == hwnd {
                    panel.hot.set(HWND::default());
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            _ => {}
        }
    }
    DefSubclassProc(hwnd, msg, w, l)
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(panel) = current().filter(|p| p.hwnd == hwnd) else {
        return DefWindowProcW(hwnd, msg, w, l);
    };
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            paint::contents(&panel, dc);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DRAWITEM if l.0 != 0 => {
            let item = &*(l.0 as *const DRAWITEMSTRUCT);
            if let Some(button) = Button::from_id(item.CtlID as usize) {
                paint::button(&panel, button, item);
                return LRESULT(1);
            }
            DefWindowProcW(hwnd, msg, w, l)
        }
        WM_COMMAND if w.0 >> 16 == BN_CLICKED as usize => {
            if let Some(button) = Button::from_id(w.0) {
                let action = panel.view.borrow().action(button);
                if let Some(action) = action {
                    queue(Event::Act(action));
                    if matches!(action, TrayAction::Quit | TrayAction::Open) {
                        close();
                    }
                }
            }
            LRESULT(0)
        }
        WM_ACTIVATE if w.0 as u16 == WA_INACTIVE as u16 => {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_CLOSE | WM_DISPLAYCHANGE | WM_DPICHANGED => {
            // Recreate on the next click. No stale handle survives Alt+F4.
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            ACTIVE.take();
            DefWindowProcW(hwnd, msg, w, l)
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

#[cfg(test)]
#[test]
fn renders_transitions_with_no_subtitle() {
    use crate::control::VddStatus;
    use crate::gui::StreamState;
    // Exercise the real Windows text path, without showing a window or
    // reading pixels from the user's desktop.
    let panel = Panel {
        hwnd: HWND::default(),
        hot: Cell::default(),
        width: 334,
        dpi: 96,
        rtl: false,
        fonts: Vec::new(),
        view: RefCell::new(TraySnapshot {
            state: StreamState::Starting,
            attempt: 1,
            second: false,
            tablet: false,
            vdd: VddStatus::Inactive,
            device: String::new(),
            link: "USB",
            fps: 60,
            display: String::new(),
        }),
    };
    unsafe {
        let dc = CreateCompatibleDC(None);
        assert!(!dc.is_invalid());
        for state in [StreamState::Starting, StreamState::ShuttingDown] {
            panel.view.borrow_mut().state = state;
            assert!(panel.view.borrow().detail().is_empty());
            paint::contents(&panel, dc);
        }
        let _ = DeleteDC(dc);
    }
}
