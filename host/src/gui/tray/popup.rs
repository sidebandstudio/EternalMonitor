//! A short-lived popup on the host window's own thread. Its buttons are
//! Windows controls with real names, focus and keyboard activation. The
//! hidden host is allowed to stay minimized while the menu is open.
use super::menu::{place_popup, reopens, Bounds, Button, TrayAction, TraySnapshot};
use crate::gui::tray_icon as icons;
use crate::i18n;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::{w, Error, Result, HSTRING};
use windows::Win32::Foundation::{
    COLORREF, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

#[path = "closing.rs"]
pub(super) mod closing;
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
    static CLOSED: Cell<Option<Instant>> = const { Cell::new(None) };
    /// It closed because the mouse button went down on its icon.
    static ON_ICON: Cell<bool> = const { Cell::new(false) };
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
    closed();
    if let Some(panel) = current() {
        unsafe {
            let _ = DestroyWindow(panel.hwnd);
        }
    }
}

fn closed() {
    CLOSED.set(Some(Instant::now()));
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
        if old.live() != view.live() || old.camera.is_some() != view.camera.is_some() {
            panel.arrange();
        }
        for button in Button::ALL {
            if let Ok(child) = GetDlgItem(panel.hwnd, button.id()) {
                let name = view.button_name(button);
                if old.button_name(button) != name {
                    let _ = SetWindowTextW(child, &HSTRING::from(name));
                }
                let _ = InvalidateRect(child, None, false);
            }
        }
        let _ = InvalidateRect(panel.hwnd, None, false);
    }
}

const CLASS: windows::core::PCWSTR = w!("EternalMonitor.QuickControls");
const MARGIN: f32 = 12.0;
const PAD: f32 = 15.0;
/// The camera's line and its button, over the last row.
const CAMERA: f32 = 68.0;
const RISE: Duration = Duration::from_millis(160);
const RISE_TIMER: usize = 1;
/// Runs while Windows doesn't give the window the focus.
const WATCH_TIMER: usize = 2;

struct Panel {
    hwnd: HWND,
    view: RefCell<TraySnapshot>,
    hot: Cell<HWND>,
    width: f32,
    dpi: u32,
    rtl: bool,
    fonts: Vec<HANDLE>,
    /// The icon it was opened from, and the room around it.
    icon: Bounds,
    work: Bounds,
    /// Where it stands once it has risen.
    place: Cell<(i32, i32)>,
    opened: Instant,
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
    fn px(&self, v: f32) -> i32 {
        (v * self.dpi as f32 / 96.0).round() as i32
    }

    fn height(&self) -> f32 {
        let view = self.view.borrow();
        let camera = if view.camera.is_some() { CAMERA } else { 0.0 };
        camera + if view.live() { 204.0 } else { 138.0 }
    }

    /// Where the camera's line begins.
    fn camera_top(&self) -> f32 {
        self.height() - PAD - 34.0 - CAMERA
    }

    /// None for a button that isn't there now.
    fn bounds(&self, button: Button) -> Option<RECT> {
        let live = self.view.borrow().live();
        let inner = self.width - 2.0 * PAD;
        self.view.borrow().action(button)?;
        let place = match button {
            Button::Second | Button::StopCamera | Button::Open => 0.0,
            Button::Quit if !live => 1.0,
            Button::Mirror | Button::Disconnect => 1.0,
            Button::Tablet | Button::Quit => 2.0,
        };
        let count = match button {
            Button::StopCamera => 1.0,
            _ if live => 3.0,
            _ => 2.0,
        };
        let gap = if button.mode().is_some() { 7.0 } else { 8.0 };
        let width = (inner - gap * (count - 1.0)) / count;
        let x = PAD + (width + gap) * place;
        let x = if self.rtl { self.width - x - width } else { x };
        let (y, height) = if button.mode().is_some() {
            (51.0, 90.0)
        } else if button == Button::StopCamera {
            (self.camera_top() + 26.0, 34.0)
        } else {
            (self.height() - PAD - 34.0, 34.0)
        };
        Some(RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + width),
            bottom: self.px(y + height),
        })
    }

    /// Puts the window over its icon and each button in its place, for what
    /// there is to show now.
    unsafe fn arrange(&self) {
        let (width, height) = (self.px(self.width), self.px(self.height()));
        let margin = self.px(MARGIN);
        self.place
            .set(place_popup(self.icon, width, height, self.work, margin));
        for button in Button::ALL {
            let Ok(child) = GetDlgItem(self.hwnd, button.id()) else {
                continue;
            };
            if let Some(r) = self.bounds(button) {
                let _ = MoveWindow(
                    child,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    false,
                );
                let _ = ShowWindow(child, SW_SHOWNA);
            } else {
                if GetFocus() == child {
                    if let Ok(open) = GetDlgItem(self.hwnd, Button::Open.id()) {
                        let _ = SetFocus(open);
                    }
                }
                let _ = ShowWindow(child, SW_HIDE);
            }
        }
        self.rise(Some((width, height)));
    }

    /// It rises the last few pixels and fades in. It is there and takes
    /// input from the first moment.
    unsafe fn rise(&self, size: Option<(i32, i32)>) {
        let gone = self.opened.elapsed().as_secs_f32() / RISE.as_secs_f32();
        let done = gone >= 1.0 || crate::gui::reduced_motion(crate::gui::Platform::Windows);
        let left = if done { 0.0 } else { (1.0 - gone).powi(3) };
        let (x, y) = self.place.get();
        let (width, height) = size.unwrap_or_default();
        let mut flags = SWP_NOACTIVATE;
        if size.is_none() {
            flags |= SWP_NOSIZE;
        }
        let y = y + self.px(8.0 * left);
        let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, x, y, width, height, flags);
        let alpha = (255.0 * (1.0 - left)).round() as u8;
        let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha, LWA_ALPHA);
        if done {
            let _ = KillTimer(self.hwnd, RISE_TIMER);
        }
    }

    /// The icon, with some room for one that Windows can't name the place of.
    fn around_icon(&self) -> Bounds {
        let room = self.px(16.0);
        Bounds {
            left: self.icon.left - room,
            top: self.icon.top - room,
            right: self.icon.right + room,
            bottom: self.icon.bottom + room,
        }
    }

    /// Without the focus, it closes when something else is clicked.
    unsafe fn watch(&self, focused: bool, pressed: bool) {
        if focused {
            let _ = KillTimer(self.hwnd, WATCH_TIMER);
            return;
        }
        let mut r = RECT::default();
        if !pressed || GetWindowRect(self.hwnd, &mut r).is_err() {
            return;
        }
        let on_it = cursor_in(Bounds {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        });
        if !on_it {
            ON_ICON.set(cursor_in(self.around_icon()));
            close();
        }
    }

    unsafe fn navigate(&self, from: Button, forward: bool) {
        let n = Button::ALL.len();
        for i in 1..=n {
            let next = Button::ALL[(from as usize + if forward { i } else { n - i }) % n];
            if self.view.borrow().action(next).is_some() {
                if let Ok(child) = GetDlgItem(self.hwnd, next.id()) {
                    // From the first key on, the focus shows.
                    let show = WPARAM((UIS_CLEAR | (UISF_HIDEFOCUS << 16)) as usize);
                    SendMessageW(self.hwnd, WM_CHANGEUISTATE, show, LPARAM(0));
                    let _ = SetFocus(child);
                    break;
                }
            }
        }
    }

    unsafe fn add_buttons(&self, instance: HINSTANCE) -> Result<()> {
        for button in Button::ALL {
            let title = HSTRING::from(self.view.borrow().button_name(button));
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("BUTTON"),
                &title,
                WS_CHILD | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                0,
                0,
                0,
                0,
                self.hwnd,
                HMENU(button.id() as usize as _),
                instance,
                None,
            )?;
            if !SetWindowSubclass(hwnd, Some(button_proc), button.id() as usize, 0).as_bool() {
                return Err(Error::from_win32());
            }
        }
        Ok(())
    }
}

pub(in crate::gui) fn high_contrast() -> bool {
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

// Every command in the user's system colors, and on displays that don't have
// enough usable space for the window.
pub(super) unsafe fn system_menu(hwnd: HWND, location: WPARAM, view: &TraySnapshot) -> Result<()> {
    let menu = CreatePopupMenu()?;
    let result = (|| -> Result<usize> {
        let state = [view.title(), view.status()].join("  ");
        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &HSTRING::from(state.trim()))?;
        for button in Button::ALL {
            if view.action(button).is_none() {
                continue;
            }
            if matches!(button, Button::Second | Button::StopCamera | Button::Open) {
                AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
            }
            let mut style = MF_STRING;
            if view.is_chosen(button) {
                style |= MF_CHECKED;
            }
            let text = HSTRING::from(button.caption());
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
    closed();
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

/// The icon that was used at `point`, or that point alone: Windows can't name
/// the place of every icon, and may name the arrow that the icon is behind.
fn icon_at(point: POINT, icon: Option<RECT>) -> Bounds {
    let (x, y) = (point.x, point.y);
    let near = |r: &RECT| {
        let (width, height) = (r.right - r.left, r.bottom - r.top);
        (r.left - width..=r.right + width).contains(&x)
            && (r.top - height..=r.bottom + height).contains(&y)
    };
    let icon = icon.filter(near);
    Bounds {
        left: icon.map_or(x, |r| r.left.min(x)),
        top: icon.map_or(y, |r| r.top.min(y)),
        right: icon.map_or(x, |r| r.right.max(x)),
        bottom: icon.map_or(y, |r| r.bottom.max(y)),
    }
}

/// The icon was clicked: whether that closes the window, or closed it as the
/// mouse button went down, instead of opening it.
pub(super) fn click_closes() -> bool {
    let on_the_icon = ON_ICON.take();
    if is_open() {
        close();
        return true;
    }
    !reopens(CLOSED.get().map(|at| at.elapsed()), on_the_icon)
}

/// Each mouse button: negative while it is down, and not 0 either if it was
/// pressed since the last call.
unsafe fn mouse_buttons() -> [i16; 3] {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].map(|button| GetAsyncKeyState(button.0.into()))
}

unsafe fn cursor_in(place: Bounds) -> bool {
    let mut at = POINT::default();
    GetCursorPos(&mut at).is_ok()
        && (place.left..place.right).contains(&at.x)
        && (place.top..place.bottom).contains(&at.y)
}

pub(super) fn show(location: WPARAM, view: TraySnapshot) -> Result<()> {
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
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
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
        let work = monitor.rcWork;
        let panel = Rc::new(Panel {
            hwnd,
            view: RefCell::new(view),
            hot: Cell::new(HWND::default()),
            dpi: GetDpiForWindow(hwnd).max(96),
            width: width(),
            rtl: i18n::is_rtl(),
            fonts: paint::load_fonts(),
            icon: icon_at(point, icons::tray_icon_rect()),
            work: Bounds {
                left: work.left,
                top: work.top,
                right: work.right,
                bottom: work.bottom,
            },
            place: Cell::default(),
            opened: Instant::now(),
        });
        ACTIVE.replace(Some(panel.clone()));
        let room = |v| panel.px(v + 2.0 * MARGIN);
        let result = (|| {
            if room(panel.width) > work.right - work.left
                || room(panel.height()) > work.bottom - work.top
            {
                return Err(Error::new(
                    windows::core::HRESULT(0x80070057u32 as i32),
                    "Tray controls exceed work area",
                ));
            }
            paint::frame(hwnd);
            panel.add_buttons(instance)?;
            // Opened with the mouse, it shows no focus until a key is used.
            SendMessageW(
                hwnd,
                WM_CHANGEUISTATE,
                WPARAM(UIS_INITIALIZE as usize),
                LPARAM(0),
            );
            panel.arrange();
            icons::set_tray_tooltip(false);
            SetTimer(hwnd, RISE_TIMER, 10, None);
            // A test doesn't put it on anyone's screen.
            let _ = ShowWindow(hwnd, if cfg!(test) { SW_HIDE } else { SW_SHOW });
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(GetDlgItem(hwnd, Button::Open.id())?);
            if GetForegroundWindow() != hwnd {
                // It can't lose a focus it never had. The click that opened
                // it doesn't count.
                mouse_buttons();
                SetTimer(hwnd, WATCH_TIMER, 30, None);
            }
            Ok(())
        })();
        if result.is_err() {
            close();
        }
        result
    }
}

fn width() -> f32 {
    if i18n::active() == i18n::Lang::En {
        344.0
    } else {
        388.0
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
        WM_TIMER if w.0 == RISE_TIMER => {
            panel.rise(None);
            LRESULT(0)
        }
        WM_TIMER if w.0 == WATCH_TIMER => {
            let pressed = mouse_buttons().iter().any(|&state| state != 0);
            panel.watch(GetForegroundWindow() == hwnd, pressed);
            LRESULT(0)
        }
        WM_ACTIVATE if w.0 as u16 == WA_INACTIVE as u16 => {
            let down = mouse_buttons().iter().any(|&state| state < 0);
            ON_ICON.set(down && cursor_in(panel.around_icon()));
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_CLOSE | WM_DISPLAYCHANGE | WM_DPICHANGED => {
            // Recreate on the next click. No stale handle survives Alt+F4.
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            closed();
            ACTIVE.take();
            icons::set_tray_tooltip(true);
            DefWindowProcW(hwnd, msg, w, l)
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

#[cfg(test)]
mod tests {
    use super::super::menu::Now;
    use super::*;
    use crate::gui::theme;
    use crate::gui::ScreenMode;
    use std::ffi::c_void;

    /// The window as it is painted, without showing one or reading pixels
    /// from the user's desktop.
    struct Painted {
        width: i32,
        height: i32,
        /// Blue, green, red and nothing, from the top left.
        pixels: Vec<u8>,
    }

    fn paint(view: &TraySnapshot, dpi: u32) -> (Panel, Painted) {
        let panel = Panel {
            hwnd: HWND::default(),
            hot: Cell::default(),
            width: width(),
            dpi,
            rtl: i18n::is_rtl(),
            fonts: paint::load_fonts(),
            view: RefCell::new(view.clone()),
            icon: icon_at(POINT::default(), None),
            work: icon_at(POINT::default(), None),
            place: Cell::default(),
            opened: Instant::now(),
        };
        let (width, height) = (panel.px(panel.width), panel.px(panel.height()));
        let painted = painted((width, height), |dc| unsafe {
            paint::contents(&panel, dc);
            for button in Button::ALL {
                let Some(r) = panel.bounds(button) else {
                    continue;
                };
                let _ = SetViewportOrgEx(dc, r.left, r.top, None);
                let item = DRAWITEMSTRUCT {
                    CtlID: button.id() as u32,
                    hwndItem: HWND(1 as _),
                    hDC: dc,
                    rcItem: RECT {
                        left: 0,
                        top: 0,
                        right: r.right - r.left,
                        bottom: r.bottom - r.top,
                    },
                    ..Default::default()
                };
                paint::button(&panel, button, &item);
            }
        });
        (panel, painted)
    }

    fn painted((width, height): (i32, i32), draw: impl FnOnce(HDC)) -> Painted {
        let mut bits: *mut c_void = std::ptr::null_mut();
        let pixels = unsafe {
            let dc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let bitmap =
                CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0).expect("a bitmap");
            let before = SelectObject(dc, bitmap);
            draw(dc);
            let _ = GdiFlush();
            let pixels =
                std::slice::from_raw_parts(bits.cast::<u8>(), (width * height * 4) as usize)
                    .to_vec();
            SelectObject(dc, before);
            let _ = DeleteObject(bitmap);
            let _ = DeleteDC(dc);
            pixels
        };
        Painted {
            width,
            height,
            pixels,
        }
    }

    /// The closing sign has room for its text in every language: with more
    /// room it says no more.
    #[test]
    fn the_closing_sign_is_never_cut() {
        let fonts = paint::load_fonts();
        for lang in i18n::Lang::ALL {
            i18n::activate(lang);
            for dpi in [96, 120, 144, 192, 288] {
                let lines = closing::lines();
                let (width, height) = closing::size(dpi, lines);
                let bright = |width| {
                    let size = (width, height);
                    let sign = painted(size, |dc| unsafe {
                        paint::sign((dpi, i18n::is_rtl()), dc, size, lines)
                    });
                    let bright = |pixel: &&[u8]| pixel[1] > 90;
                    sign.pixels.chunks(4).filter(bright).count()
                };
                let (as_is, wider) = (bright(width), bright(width + 200));
                assert!(as_is > 100, "{lang:?} at {dpi}: {as_is}");
                assert_eq!(as_is, wider, "{lang:?} at {dpi}");
            }
        }
        for font in fonts {
            let _ = unsafe { RemoveFontMemResourceEx(font) };
        }
    }

    impl Painted {
        fn at(&self, x: i32, y: i32) -> [u8; 3] {
            let i = ((y * self.width + x) * 4) as usize;
            [self.pixels[i + 2], self.pixels[i + 1], self.pixels[i]]
        }
    }

    fn rgb(color: eframe::egui::Color32) -> [u8; 3] {
        [color.r(), color.g(), color.b()]
    }

    fn view(now: Now, mode: ScreenMode) -> TraySnapshot {
        TraySnapshot {
            now,
            device: "Sam's iPad".into(),
            mode: Some(mode),
            camera: None,
        }
    }

    fn filming(mut view: TraySnapshot) -> TraySnapshot {
        view.camera = Some("Sam's iPhone".into());
        view
    }

    #[test]
    fn only_the_chosen_mode_is_lit() {
        for chosen in [ScreenMode::Second, ScreenMode::Mirror, ScreenMode::Tablet] {
            let (panel, painted) = paint(&view(Now::Connected(true), chosen), 192);
            for button in Button::ALL {
                let Some(mode) = button.mode() else { continue };
                let r = panel.bounds(button).expect("the modes are there");
                let edge = painted.at((r.left + r.right) / 2, r.top);
                let lit = edge == rgb(theme::ACCENT);
                assert_eq!(lit, mode == chosen, "{button:?} with {chosen:?}: {edge:?}");
            }
        }
    }

    #[test]
    fn no_mode_is_lit_while_the_device_shows_its_buttons() {
        let mut view = view(Now::Connected(true), ScreenMode::Second);
        view.mode = None;
        let (panel, painted) = paint(&view, 192);
        for button in Button::ALL.into_iter().filter(|b| b.mode().is_some()) {
            let r = panel.bounds(button).expect("the modes are there");
            let edge = painted.at((r.left + r.right) / 2, r.top);
            assert_ne!(edge, rgb(theme::ACCENT), "{button:?}");
        }
    }

    #[test]
    fn buttons_stay_inside_and_apart_in_every_state() {
        for dpi in [96, 120, 144, 192, 288] {
            let states =
                [Now::Connected(false), Now::Ready].map(|now| view(now, ScreenMode::Mirror));
            for view in states.iter().cloned().chain(states.clone().map(filming)) {
                let (panel, painted) = paint(&view, dpi);
                let shown: Vec<_> = Button::ALL
                    .into_iter()
                    .filter_map(|button| panel.bounds(button))
                    .collect();
                let camera = usize::from(view.camera.is_some());
                assert_eq!(shown.len(), camera + if view.live() { 6 } else { 2 });
                for (n, a) in shown.iter().enumerate() {
                    assert!(a.left > 0 && a.right < painted.width && a.bottom < painted.height);
                    for b in &shown[n + 1..] {
                        assert!(
                            a.right <= b.left
                                || b.right <= a.left
                                || a.bottom <= b.top
                                || b.bottom <= a.top
                        );
                    }
                }
            }
        }
    }

    fn open(mode: ScreenMode) -> Rc<Panel> {
        show(WPARAM(100 << 16 | 100), view(Now::Connected(true), mode)).expect("it opens");
        current().expect("it is open")
    }

    /// What Windows has waiting for this thread's windows.
    fn dispatch() {
        let mut message = MSG::default();
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
    }

    #[test]
    fn a_second_click_on_the_icon_closes_it() {
        assert!(!click_closes(), "the first one opens it");
        open(ScreenMode::Second);
        assert!(click_closes());
        assert!(!is_open());
        // The rest of that click, then the next one.
        assert!(click_closes());
        let ago = |ms| Some(Instant::now() - Duration::from_millis(ms));
        CLOSED.set(ago(1000));
        assert!(!click_closes());
        // The mouse button went down on the icon a second ago.
        ON_ICON.set(true);
        assert!(click_closes());
        assert!(!click_closes(), "only that click");
    }

    #[test]
    fn a_click_elsewhere_closes_it() {
        let panel = open(ScreenMode::Second);
        unsafe {
            SendMessageW(
                panel.hwnd,
                WM_ACTIVATE,
                WPARAM(WA_INACTIVE as usize),
                LPARAM(0),
            )
        };
        dispatch();
        assert!(!is_open());

        // Without the focus there is nothing to lose.
        let panel = open(ScreenMode::Second);
        unsafe {
            panel.watch(false, false);
            assert!(is_open());
            panel.watch(false, true);
        }
        assert!(!is_open());
    }

    #[test]
    fn the_chosen_mode_moves_to_the_name_of_its_button() {
        let panel = open(ScreenMode::Second);
        let name = |button: Button| unsafe {
            let mut text = [0u16; 64];
            let child = GetDlgItem(panel.hwnd, button.id()).expect("the button");
            let length = GetWindowTextW(child, &mut text) as usize;
            String::from_utf16_lossy(&text[..length])
        };
        assert_eq!(name(Button::Second), "Second screen (chosen)");
        update(view(Now::Connected(true), ScreenMode::Mirror));
        assert_eq!(name(Button::Second), "Second screen");
        assert_eq!(name(Button::Mirror), "Mirror (chosen)");
        close();
    }

    #[test]
    fn stop_comes_and_goes_with_the_camera() {
        let connected = view(Now::Connected(true), ScreenMode::Second);
        let panel = open(ScreenMode::Second);
        let height = || {
            let mut r = RECT::default();
            unsafe { GetWindowRect(panel.hwnd, &mut r) }.unwrap();
            r.bottom - r.top
        };
        let before = height();
        update(filming(connected.clone()));
        assert_eq!(height(), before + panel.px(CAMERA));
        let stop = unsafe { GetDlgItem(panel.hwnd, Button::StopCamera.id()) }.unwrap();
        unsafe { SendMessageW(stop, BM_CLICK, WPARAM(0), LPARAM(0)) };
        assert!(matches!(next(), Some(Event::Act(TrayAction::StopCamera))));
        update(connected);
        assert_eq!(height(), before);
        close();
    }

    #[test]
    fn it_opens_from_the_icon_or_from_where_the_click_was() {
        let at = |x, y| POINT { x, y };
        let icon = RECT {
            left: 1684,
            top: 1036,
            right: 1716,
            bottom: 1076,
        };
        let sides = |b: Bounds| (b.left, b.top, b.right, b.bottom);
        let whole = (1684, 1036, 1716, 1076);
        assert_eq!(sides(icon_at(at(1700, 1070), Some(icon))), whole);
        // Beside the picture, still on its button.
        let beside = sides(icon_at(at(1700, 1030), Some(icon)));
        assert_eq!(beside, (1684, 1030, 1716, 1076));
        // Another icon, or none.
        let click = (1700, 900, 1700, 900);
        assert_eq!(sides(icon_at(at(1700, 900), Some(icon))), click);
        assert_eq!(sides(icon_at(at(1700, 900), None)), click);
    }

    /// A word drawn from two fonts looks broken, so one font has it all.
    #[test]
    fn one_font_has_every_character_of_a_text() {
        for lang in [i18n::Lang::ZhHans, i18n::Lang::Ja, i18n::Lang::Ko] {
            i18n::activate(lang);
            let mut texts: Vec<_> = Button::ALL.into_iter().map(Button::caption).collect();
            for now in [
                Now::Fallback,
                Now::Paused,
                Now::Code,
                Now::InTheWay(i18n::tr("No network")),
                Now::Disconnected,
                Now::Starting,
                Now::Ready,
            ] {
                let view = view(now, ScreenMode::Second);
                texts.extend([view.status(), view.note()]);
                if !view.live() {
                    texts.push(view.title().to_string().leak());
                }
            }
            for text in texts.into_iter().filter(|text| !text.is_empty()) {
                assert_ne!(paint::face(text), "Geist", "{text}");
                // None on a Windows without that language's font.
                if let Some(missing) = paint::missing(text) {
                    assert_eq!(missing, "", "{text} in {}", paint::face(text));
                }
            }
        }
        i18n::activate(i18n::Lang::En);
    }

    /// Saves pictures of the window to look at in `EM_TRAY_PICTURES`.
    #[test]
    #[ignore = "draws pictures for a review"]
    fn draw_pictures() {
        let folder = std::path::PathBuf::from(
            std::env::var_os("EM_TRAY_PICTURES").expect("EM_TRAY_PICTURES names a folder"),
        );
        for lang in i18n::Lang::ALL {
            i18n::activate(lang);
            for (name, now, mode) in [
                ("second", Now::Connected(false), ScreenMode::Second),
                ("mirror", Now::Connected(true), ScreenMode::Mirror),
                ("tablet", Now::Connected(true), ScreenMode::Tablet),
                ("for-now", Now::Fallback, ScreenMode::Second),
                ("ready", Now::Ready, ScreenMode::Second),
                ("disconnected", Now::Disconnected, ScreenMode::Second),
                (
                    "in-the-way",
                    Now::InTheWay(i18n::tr("No network")),
                    ScreenMode::Second,
                ),
            ] {
                for (with, view) in [("", view(now, mode)), ("-camera", filming(view(now, mode)))] {
                    let (_, painted) = paint(&view, 192);
                    let file = folder.join(format!("{}-{name}{with}.bmp", lang.code()));
                    std::fs::write(file, painted.bmp()).expect("the picture is saved");
                }
            }
        }
        i18n::activate(i18n::Lang::En);
    }

    impl Painted {
        fn bmp(&self) -> Vec<u8> {
            let mut file = b"BM".to_vec();
            for value in [
                54 + self.pixels.len() as i32,
                0,
                54,
                40,
                self.width,
                -self.height,
            ] {
                file.extend(value.to_le_bytes());
            }
            file.extend([1, 0, 32, 0]);
            file.extend([0; 24]);
            file.extend(&self.pixels);
            file
        }
    }
}
