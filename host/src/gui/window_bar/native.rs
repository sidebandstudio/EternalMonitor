//! The window's bar on Windows. The app's own header is the bar: Windows
//! keeps the frame with its edges, shadow, menus and Snap, only the strip on
//! top is the app's to draw. Before a page is painted and when that ends, with
//! high contrast, or when it can't be set up, Windows' own bar is there, on
//! Windows 11 in the app's colours.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use eframe::egui::{self, Color32};
use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
use parking_lot::Mutex;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT,
    DWMWA_TEXT_COLOR, DWMWINDOWATTRIBUTE,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MonitorFromRect, ScreenToClient, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, GetSystemMetricsForDpi,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetActiveWindow, GetCapture, TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
    TRACKMOUSEEVENT_FLAGS,
};
use windows::Win32::UI::Shell::{
    DefSubclassProc, RemoveWindowSubclass, SHAppBarMessage, SetWindowSubclass, ABE_BOTTOM,
    ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::Caption;
use crate::gui::renderer;
use crate::gui::theme::{BORDER_STRONG, CANVAS, TEXT, TEXT_MUTED};
use crate::gui::tray::high_contrast;

const SUBCLASS_ID: usize = 3;
/// The left button is down, in a mouse message.
const LEFT_IS_DOWN: usize = 1;
const SPACE: usize = 0x20;
/// What a taskbar that hides itself needs of the screen's edge to come out.
const TASKBAR_EDGE: i32 = 2;
/// The header may be the bar now, or may not any more.
const SETTLE: u32 = WM_APP + 5;
/// A later launch asks for Windows' own bar ([`super::NORMAL_ARG`]).
const NORMAL_BAR: PCWSTR = w!("EternalMonitorNormalTitleBar");

/// The header is the window's bar.
static OURS: AtomicBool = AtomicBool::new(false);
/// Nobody asked for Windows' own.
static ALLOWED: AtomicBool = AtomicBool::new(false);
/// The page is painted.
static PAINTED: AtomicBool = AtomicBool::new(false);
/// The window waits for its first page, with the header as its bar in it. It
/// comes on the screen with that page.
static STARTS: AtomicBool = AtomicBool::new(false);
/// A later launch asked for Windows' own bar.
static ASKED: AtomicBool = AtomicBool::new(false);
/// The pointer is over our maximize button, which Windows takes for its own
/// and offers Snap at.
static OVER_MAXIMIZE: AtomicBool = AtomicBool::new(false);
/// The window moves to a screen with another scale: what winit adds to its
/// height for a bar of Windows'.
static TOO_HIGH: AtomicI32 = AtomicI32::new(0);
static MAP: Mutex<Map> = Mutex::new(Map::EMPTY);

/// What is where in the header, in the window's own pixels.
#[derive(Clone)]
pub(super) struct Map {
    height: i32,
    /// Buttons and whatever else takes the mouse itself.
    taken: Vec<RECT>,
    maximize: Option<RECT>,
}

impl Map {
    const EMPTY: Self = Self {
        height: 0,
        taken: Vec::new(),
        maximize: None,
    };

    pub(super) fn new(bar: f32, scale: f32, taken: &[egui::Rect], maximize: egui::Rect) -> Self {
        let pixels = |rect: &egui::Rect| RECT {
            left: (rect.left() * scale).floor() as i32,
            top: (rect.top() * scale).floor() as i32,
            right: (rect.right() * scale).ceil() as i32,
            bottom: (rect.bottom() * scale).ceil() as i32,
        };
        Self {
            height: (bar * scale).round() as i32,
            taken: taken.iter().map(pixels).collect(),
            maximize: Some(pixels(&maximize)),
        }
    }

    /// What Windows is to take the point for. `edge` is how far the window's
    /// top edge reaches down for the mouse; a maximized window has none.
    fn at(&self, at: POINT, width: i32, edge: i32, maximized: bool) -> u32 {
        let over = |rect: &RECT| {
            (rect.left..rect.right).contains(&at.x) && (rect.top..rect.bottom).contains(&at.y)
        };
        let maximize = self.maximize.as_ref().is_some_and(over);
        let taken = maximize || self.taken.iter().any(over);
        // Most of a button is the button's.
        let edge = if taken { edge / 2 } else { edge };
        if !maximized && at.y < edge {
            return match at.x {
                x if x < edge => HTTOPLEFT,
                x if x >= width - edge => HTTOPRIGHT,
                _ => HTTOP,
            };
        }
        match at.y < self.height {
            _ if maximize => HTMAXBUTTON,
            true if !taken => HTCAPTION,
            _ => HTCLIENT,
        }
    }
}

fn is_ours() -> bool {
    OURS.load(Ordering::Relaxed)
}

/// Whether the page has the three buttons: also in the first one, which the
/// window waits for before it shows.
pub(super) fn has_buttons() -> bool {
    is_ours() || STARTS.load(Ordering::Relaxed)
}

/// `painted`: whether the pages before this one were.
pub(super) fn follow(painted: bool) {
    static FIRST: AtomicBool = AtomicBool::new(true);
    if !FIRST.swap(false, Ordering::Relaxed) {
        STARTS.store(false, Ordering::Relaxed);
    }
    if PAINTED.swap(painted, Ordering::Relaxed) != painted {
        settle_soon();
    }
}

pub(super) fn allow(ours: bool) {
    ALLOWED.store(ours, Ordering::Relaxed);
    settle_soon();
}

/// Once for each later launch that asked for Windows' own bar.
pub(in crate::gui) fn normal_bar_was_asked_for() -> bool {
    ASKED.swap(false, Ordering::Relaxed)
}

/// From another launch, for the window of the one that runs.
pub(crate) fn ask_for_the_normal_bar(hwnd: HWND) {
    // SAFETY: a message to a window; one that is gone is an error.
    unsafe {
        let _ = PostMessageW(hwnd, normal_bar(), WPARAM(0), LPARAM(0));
    }
}

fn normal_bar() -> u32 {
    static MESSAGE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    // SAFETY: only names a message.
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(NORMAL_BAR) })
}

/// Not in the middle of a page: the window's frame changes.
fn settle_soon() {
    let hwnd = HWND(WINDOW.load(Ordering::Relaxed) as _);
    if !hwnd.is_invalid() {
        // SAFETY: a message to a window; one that is gone is an error.
        let _ = unsafe { PostMessageW(hwnd, SETTLE, WPARAM(0), LPARAM(0)) };
    }
}

/// The header is the bar if it may be and can be.
unsafe fn settle(hwnd: HWND) {
    let may = ALLOWED.load(Ordering::Relaxed) && PAINTED.load(Ordering::Relaxed);
    take(hwnd, may && !high_contrast());
}

pub(super) fn publish(map: Map) {
    *MAP.lock() = map;
}

fn window(cc: &eframe::CreationContext<'_>) -> Option<HWND> {
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(window) => Some(HWND(window.hwnd.get() as _)),
        _ => None,
    }
}

pub(super) fn set_up(cc: &eframe::CreationContext<'_>, ours: bool) {
    let Some(hwnd) = window(cc) else {
        return;
    };
    WINDOW.store(hwnd.0 as isize, Ordering::Relaxed);
    // SAFETY: the window is this thread's own, and the handler goes with it.
    // Without the handler the bar stays as Windows has it.
    unsafe {
        if SetWindowSubclass(hwnd, Some(window_proc), SUBCLASS_ID, 0).as_bool() {
            paint(hwnd, GetActiveWindow() == hwnd);
            ALLOWED.store(ours, Ordering::Relaxed);
            STARTS.store(ours && !high_contrast(), Ordering::Relaxed);
        } else {
            tracing::warn!("The window keeps the bar Windows draws");
        }
    }
}

static WINDOW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// As Windows' own button would. Closing goes the way it always goes.
pub(super) fn click(button: Caption) {
    let hwnd = HWND(WINDOW.load(Ordering::Relaxed) as _);
    let command = match button {
        Caption::Minimize => SC_MINIMIZE,
        Caption::Maximize if is_maximized() => SC_RESTORE,
        Caption::Maximize => SC_MAXIMIZE,
        Caption::Close => SC_CLOSE,
    };
    // SAFETY: a message to a window; one that is gone is an error.
    let _ = unsafe { PostMessageW(hwnd, WM_SYSCOMMAND, WPARAM(command as usize), LPARAM(0)) };
}

pub(super) fn is_maximized() -> bool {
    // SAFETY: only asks; a window that is gone is not maximized.
    unsafe { IsZoomed(HWND(WINDOW.load(Ordering::Relaxed) as _)) }.as_bool()
}

/// Makes the header the window's bar, or gives Windows its own back. The page
/// keeps its size.
unsafe fn take(hwnd: HWND, ours: bool) {
    if OURS.swap(ours, Ordering::Relaxed) == ours {
        return;
    }
    let grows = if ours {
        -too_high(hwnd)
    } else {
        height_of_windows_bar(hwnd)
    };
    let mut outer = RECT::default();
    let mut flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
    if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        flags |= SWP_NOSIZE;
    }
    let known = GetWindowRect(hwnd, &mut outer).is_ok();
    if !known {
        flags |= SWP_NOSIZE;
    }
    let (width, height) = (outer.right - outer.left, outer.bottom - outer.top);
    let _ = SetWindowPos(hwnd, None, 0, 0, width, height + grows, flags);
    if ours && known && !IsIconic(hwnd).as_bool() && strip_above(hwnd) > edge(hwnd) {
        // Never two bars, and never none.
        tracing::warn!("The window keeps the bar Windows draws");
        ALLOWED.store(false, Ordering::Relaxed);
        take(hwnd, false);
    }
}

/// The window's edge for the mouse, which a maximized window has off screen.
unsafe fn edge(hwnd: HWND) -> i32 {
    let dpi = GetDpiForWindow(hwnd);
    GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
}

/// What Windows' own bar takes, the edge above it included.
unsafe fn height_of_windows_bar(hwnd: HWND) -> i32 {
    let mut frame = RECT::default();
    let style = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32);
    let extended = WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
    let dpi = GetDpiForWindow(hwnd);
    match AdjustWindowRectExForDpi(&mut frame, style, false, extended, dpi) {
        Ok(()) => -frame.top,
        Err(_) => 0,
    }
}

/// What the window has above its page.
unsafe fn strip_above(hwnd: HWND) -> i32 {
    let (mut outer, mut page) = (RECT::default(), POINT::default());
    if GetWindowRect(hwnd, &mut outer).is_err() || !ClientToScreen(hwnd, &mut page).as_bool() {
        return 0;
    }
    page.y - outer.top
}

/// winit counts Windows' bar into the height of the window, though it is part
/// of the page.
unsafe fn too_high(hwnd: HWND) -> i32 {
    match is_ours() {
        true if IsZoomed(hwnd).as_bool() => height_of_windows_bar(hwnd) - edge(hwnd),
        true => height_of_windows_bar(hwnd),
        false => 0,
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

/// The page reaches to the window's top. The other three edges stay as
/// Windows has them, outside of what is seen.
unsafe fn page_size(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let page = &raw mut (*(lparam.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0];
    // Where the window goes, which can be another screen than it is on.
    let window = *page;
    let result = DefSubclassProc(hwnd, WM_NCCALCSIZE, wparam, lparam);
    if result.0 != 0 {
        return result;
    }
    (*page).top = window.top;
    if IsZoomed(hwnd).as_bool() {
        (*page).top += edge(hwnd);
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let screen = MonitorFromRect(&window, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(screen, &mut monitor).as_bool() {
            let screen = monitor.rcMonitor;
            *page = beside_the_taskbar(*page, screen, |edge| hides_at(screen, edge));
        }
    }
    result
}

/// Whether a taskbar hides itself at that edge of the screen.
unsafe fn hides_at(screen: RECT, edge: u32) -> bool {
    let mut bar = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        uEdge: edge,
        rc: screen,
        ..Default::default()
    };
    SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut bar) != 0
}

/// A taskbar that hides itself comes out when the pointer reaches the edge of
/// the screen, unless a window covers that edge to its last pixel. `page` as
/// it was, if nothing would be left of it: then it isn't on that screen.
fn beside_the_taskbar(page: RECT, screen: RECT, hides_at: impl Fn(u32) -> bool) -> RECT {
    let mut rest = page;
    if hides_at(ABE_TOP) {
        rest.top = rest.top.max(screen.top + TASKBAR_EDGE);
    }
    if hides_at(ABE_BOTTOM) {
        rest.bottom = rest.bottom.min(screen.bottom - TASKBAR_EDGE);
    }
    if hides_at(ABE_LEFT) {
        rest.left = rest.left.max(screen.left + TASKBAR_EDGE);
    }
    if hides_at(ABE_RIGHT) {
        rest.right = rest.right.min(screen.right - TASKBAR_EDGE);
    }
    let is_empty = rest.right <= rest.left || rest.bottom <= rest.top;
    if is_empty {
        page
    } else {
        rest
    }
}

/// A place on the screen from a message, in the window's own pixels.
unsafe fn point(hwnd: HWND, lparam: LPARAM) -> POINT {
    let mut at = POINT {
        x: i32::from(lparam.0 as i16),
        y: i32::from((lparam.0 >> 16) as i16),
    };
    let _ = ScreenToClient(hwnd, &mut at);
    at
}

unsafe fn what_is_at(hwnd: HWND, lparam: LPARAM) -> u32 {
    let mut page = RECT::default();
    if GetClientRect(hwnd, &mut page).is_err() {
        return HTCLIENT;
    }
    let at = point(hwnd, lparam);
    let mut map = MAP.lock().clone();
    if map.height == 0 {
        // Nothing drawn yet: it can be moved all the same.
        map.height = (super::HEIGHT * GetDpiForWindow(hwnd) as f32 / 96.0) as i32;
    }
    map.at(at, page.right, edge(hwnd), IsZoomed(hwnd).as_bool())
}

/// Tells the page about the mouse over the maximize button, which Windows
/// doesn't: that button is Windows' as far as it knows.
unsafe fn tell_the_page(hwnd: HWND, message: u32, keys: usize, lparam: LPARAM) {
    let at = point(hwnd, lparam);
    let at = (at.x as u16 as isize) | ((at.y as u16 as isize) << 16);
    DefSubclassProc(hwnd, message, WPARAM(keys), LPARAM(at));
}

unsafe fn track(hwnd: HWND, flags: TRACKMOUSEEVENT_FLAGS) {
    let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: flags,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    });
}

/// The pointer left the maximize button for something that isn't the page.
unsafe fn left_maximize(hwnd: HWND) {
    if OVER_MAXIMIZE.swap(false, Ordering::Relaxed) && GetCapture() != hwnd {
        DefSubclassProc(hwnd, WM_MOUSELEAVE, WPARAM(0), LPARAM(0));
    }
}

/// The window's menu, as a right click on any bar opens it.
unsafe fn window_menu(hwnd: HWND, lparam: LPARAM) {
    let menu = GetSystemMenu(hwnd, false);
    if menu.is_invalid() {
        return;
    }
    let maximized = IsZoomed(hwnd).as_bool();
    for (item, on) in [
        (SC_RESTORE, maximized),
        (SC_MOVE, !maximized),
        (SC_SIZE, !maximized),
        (SC_MINIMIZE, true),
        (SC_MAXIMIZE, !maximized),
        (SC_CLOSE, true),
    ] {
        let state = if on { MF_ENABLED } else { MF_GRAYED };
        let _ = EnableMenuItem(menu, item, MF_BYCOMMAND | state);
    }
    let _ = SetMenuDefaultItem(menu, SC_CLOSE, 0);
    let (x, y) = (lparam.0 as i16, (lparam.0 >> 16) as i16);
    let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON;
    let BOOL(chosen) = TrackPopupMenu(menu, flags, x.into(), y.into(), 0, hwnd, None);
    if chosen != 0 {
        let _ = PostMessageW(hwnd, WM_SYSCOMMAND, WPARAM(chosen as usize), LPARAM(0));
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
        WM_SETTINGCHANGE | WM_THEMECHANGED => {
            paint(hwnd, GetActiveWindow() == hwnd);
            settle(hwnd);
        }
        SETTLE => {
            settle(hwnd);
            return LRESULT(0);
        }
        _ if message == normal_bar() => {
            ASKED.store(true, Ordering::Relaxed);
            ALLOWED.store(false, Ordering::Relaxed);
            settle(hwnd);
            return LRESULT(0);
        }
        // It shows once the first page is painted: the bar changes before
        // anybody sees it.
        WM_SHOWWINDOW if wparam.0 != 0 && STARTS.swap(false, Ordering::Relaxed) => {
            let counts = renderer::counts();
            PAINTED.store(counts.presented > 0 && counts.lost == 0, Ordering::Relaxed);
            settle(hwnd);
        }
        WM_NCDESTROY => {
            let _ = RemoveWindowSubclass(hwnd, Some(window_proc), id);
        }
        // Alt+Space opens the window's menu, whoever draws the bar. winit
        // keeps the key to itself.
        WM_SYSCHAR if wparam.0 == SPACE => {
            let command = WPARAM(SC_KEYMENU as usize);
            let _ = PostMessageW(hwnd, WM_SYSCOMMAND, command, LPARAM(SPACE as isize));
            return LRESULT(0);
        }
        _ if !is_ours() => {}
        WM_NCCALCSIZE if wparam.0 != 0 => return page_size(hwnd, wparam, lparam),
        WM_NCHITTEST => {
            let edge = DefSubclassProc(hwnd, message, wparam, lparam);
            if edge != LRESULT(HTCLIENT as isize) {
                return edge;
            }
            return LRESULT(what_is_at(hwnd, lparam) as isize);
        }
        WM_DPICHANGED => {
            TOO_HIGH.store(too_high(hwnd), Ordering::Relaxed);
            let result = DefSubclassProc(hwnd, message, wparam, lparam);
            TOO_HIGH.store(0, Ordering::Relaxed);
            return result;
        }
        WM_WINDOWPOSCHANGING => {
            let place = lparam.0 as *mut WINDOWPOS;
            if !(*place).flags.contains(SWP_NOSIZE) {
                (*place).cy -= TOO_HIGH.load(Ordering::Relaxed);
            }
        }
        WM_NCMOUSEMOVE if wparam.0 as u32 == HTMAXBUTTON => {
            OVER_MAXIMIZE.store(true, Ordering::Relaxed);
            tell_the_page(hwnd, WM_MOUSEMOVE, 0, lparam);
            track(hwnd, TME_LEAVE | TME_NONCLIENT);
            return LRESULT(0);
        }
        WM_NCMOUSEMOVE | WM_NCMOUSELEAVE => left_maximize(hwnd),
        // winit asked for it, but the pointer is still where the page has a
        // button.
        WM_MOUSELEAVE if OVER_MAXIMIZE.load(Ordering::Relaxed) => return LRESULT(0),
        WM_MOUSEMOVE if GetCapture() != hwnd && OVER_MAXIMIZE.swap(false, Ordering::Relaxed) => {
            track(hwnd, TME_LEAVE);
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wparam.0 as u32 == HTMAXBUTTON => {
            tell_the_page(hwnd, WM_LBUTTONDOWN, LEFT_IS_DOWN, lparam);
            return LRESULT(0);
        }
        WM_NCLBUTTONUP if wparam.0 as u32 == HTMAXBUTTON => {
            tell_the_page(hwnd, WM_LBUTTONUP, 0, lparam);
            return LRESULT(0);
        }
        WM_NCRBUTTONUP if wparam.0 as u32 == HTCAPTION => {
            window_menu(hwnd, lparam);
            return LRESULT(0);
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

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> egui::Rect {
        egui::Rect::from_min_max(
            egui::pos2(left as f32, top as f32),
            egui::pos2(right as f32, bottom as f32),
        )
    }

    /// At every scale: the bar moves the window, its buttons stay buttons,
    /// and the window's top edge can be reached all along.
    #[test]
    fn the_header_is_the_windows_bar() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let taken = [
                rect(600, 7, 670, 37),
                rect(682, 0, 728, 44),
                rect(774, 0, 820, 44),
            ];
            let map = Map::new(44.0, scale, &taken, rect(728, 0, 774, 44));
            let edge = (8.0 * scale) as i32;
            let width = (820.0 * scale) as i32;
            let at = |x: f32, y: f32, maximized| {
                let at = POINT {
                    x: (x * scale) as i32,
                    y: (y * scale) as i32,
                };
                map.at(at, width, edge, maximized)
            };
            for maximized in [false, true] {
                assert_eq!(at(300.0, 20.0, maximized), HTCAPTION);
                assert_eq!(at(676.0, 20.0, maximized), HTCAPTION, "between two");
                assert_eq!(at(630.0, 20.0, maximized), HTCLIENT, "Settings");
                assert_eq!(at(700.0, 20.0, maximized), HTCLIENT, "Minimize");
                assert_eq!(at(750.0, 20.0, maximized), HTMAXBUTTON);
                assert_eq!(at(800.0, 20.0, maximized), HTCLIENT, "Close");
                assert_eq!(at(300.0, 50.0, maximized), HTCLIENT, "the page");
            }
            assert_eq!(at(300.0, 2.0, false), HTTOP);
            assert_eq!(at(750.0, 2.0, false), HTTOP);
            assert_eq!(at(750.0, 6.0, false), HTMAXBUTTON);
            assert_eq!(at(2.0, 2.0, false), HTTOPLEFT);
            assert_eq!(at(818.0, 2.0, false), HTTOPRIGHT);
            // Into the corner of the screen and click: that closes it.
            assert_eq!(at(819.0, 0.0, true), HTCLIENT);
            assert_eq!(at(300.0, 0.0, true), HTCAPTION);
            assert_eq!(at(750.0, 0.0, true), HTMAXBUTTON);
        }
    }

    /// Before the first page is drawn there is nothing to click, and the
    /// window moves.
    #[test]
    fn a_window_with_nothing_drawn_can_be_moved() {
        let mut map = Map::EMPTY;
        map.height = 44;
        let at = |x, y| map.at(POINT { x, y }, 820, 8, false);
        assert_eq!(at(800, 20), HTCAPTION);
        assert_eq!(at(800, 60), HTCLIENT);
    }

    /// What the window has stands in statics, so one test at a time.
    static ONE_WINDOW: Mutex<()> = Mutex::new(());

    /// A window that never comes on the screen, as Windows makes any other.
    unsafe fn a_window() -> HWND {
        let class = w!("EternalMonitor window bar test");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(plain),
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("bar"),
            WS_OVERLAPPEDWINDOW,
            100,
            100,
            820,
            640,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        assert!(SetWindowSubclass(hwnd, Some(window_proc), SUBCLASS_ID, 0).as_bool());
        hwnd
    }

    unsafe extern "system" fn plain(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(hwnd, message, wparam, lparam)
    }

    unsafe fn page(hwnd: HWND) -> (i32, i32) {
        let mut page = RECT::default();
        GetClientRect(hwnd, &mut page).unwrap();
        (page.right, page.bottom)
    }

    /// The header takes the place of Windows' bar and gives it back, and the
    /// page keeps its size both times.
    #[test]
    fn the_strip_on_top_is_the_headers_until_windows_gets_it_back() {
        let _one = ONE_WINDOW.lock();
        unsafe {
            let hwnd = a_window();
            let size = page(hwnd);
            let bar = strip_above(hwnd);
            assert_eq!(bar, height_of_windows_bar(hwnd));
            assert!(bar > edge(hwnd));

            take(hwnd, true);
            assert!(is_ours());
            assert_eq!(strip_above(hwnd), 0);
            assert_eq!(page(hwnd), size);

            let what = |x: i32, y: i32| {
                let mut at = POINT { x, y };
                let _ = ClientToScreen(hwnd, &mut at);
                let at = (at.x as u16 as isize) | ((at.y as u16 as isize) << 16);
                SendMessageW(hwnd, WM_NCHITTEST, WPARAM(0), LPARAM(at)).0 as u32
            };
            // As it is before the first page is drawn.
            publish(Map::EMPTY);
            assert_eq!(what(300, edge(hwnd) + 4), HTCAPTION);
            assert_eq!(what(300, 1), HTTOP);
            assert_eq!(what(300, 200), HTCLIENT);
            assert_eq!(what(-2, 200), HTLEFT);
            assert_eq!(what(size.0 + 2, 200), HTRIGHT);
            assert_eq!(what(300, size.1 + 2), HTBOTTOM);
            assert_eq!(what(-2, size.1 + 2), HTBOTTOMLEFT);
            assert_eq!(what(size.0 + 2, size.1 + 2), HTBOTTOMRIGHT);

            // On its way to a screen with another scale, winit asks for a bar
            // of Windows' on top of the page.
            TOO_HIGH.store(too_high(hwnd), Ordering::Relaxed);
            let mut outer = RECT::default();
            GetWindowRect(hwnd, &mut outer).unwrap();
            let (width, height) = (outer.right - outer.left, outer.bottom - outer.top);
            let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
            SetWindowPos(hwnd, None, 0, 0, width, height + bar, flags).unwrap();
            TOO_HIGH.store(0, Ordering::Relaxed);
            assert_eq!(page(hwnd), size);

            // Nobody waits for messages here, so it stays to be found.
            let mut posted = MSG::default();
            SendMessageW(hwnd, WM_SYSCHAR, WPARAM(SPACE), LPARAM(0));
            let kind = WM_SYSCOMMAND;
            assert!(PeekMessageW(&mut posted, hwnd, kind, kind, PM_REMOVE).as_bool());
            assert_eq!(posted.wParam, WPARAM(SC_KEYMENU as usize));
            assert_eq!(posted.lParam, LPARAM(SPACE as isize));

            take(hwnd, false);
            assert!(!is_ours());
            assert_eq!(strip_above(hwnd), bar);
            assert_eq!(page(hwnd), size);
            DestroyWindow(hwnd).unwrap();
        }
    }

    /// Windows' own bar is there until the first page, comes back when no
    /// page is painted any more, whatever else changes meanwhile, and stays
    /// once it was asked for.
    #[test]
    fn the_header_is_the_bar_only_while_a_page_is_painted() {
        use eframe::egui_wgpu::winit::PRESENTED_FRAMES;
        let _one = ONE_WINDOW.lock();
        let send = |hwnd, message, on: usize| unsafe {
            SendMessageW(hwnd, message, WPARAM(on), LPARAM(0));
        };
        unsafe {
            let hwnd = a_window();
            let size = page(hwnd);
            let bar = strip_above(hwnd);
            let is_ours = |ours: bool, when: &str| {
                assert_eq!(is_ours(), ours, "{when}");
                assert_eq!(strip_above(hwnd), if ours { 0 } else { bar }, "{when}");
                assert_eq!(page(hwnd), size, "{when}");
            };
            ALLOWED.store(true, Ordering::Relaxed);
            STARTS.store(true, Ordering::Relaxed);
            assert!(has_buttons(), "in the page the window waits for");
            is_ours(false, "before a page");
            send(hwnd, WM_SHOWWINDOW, 1);
            is_ours(false, "shown without a page");
            assert!(!has_buttons());

            PRESENTED_FRAMES.fetch_add(1, Ordering::SeqCst);
            STARTS.store(true, Ordering::Relaxed);
            send(hwnd, WM_SHOWWINDOW, 1);
            is_ours(true, "shown with its page");

            PAINTED.store(false, Ordering::Relaxed);
            send(hwnd, SETTLE, 0);
            is_ours(false, "nothing is painted any more");
            for change in [WM_THEMECHANGED, WM_SETTINGCHANGE] {
                send(hwnd, change, 0);
                is_ours(false, "another theme");
            }
            PAINTED.store(true, Ordering::Relaxed);
            send(hwnd, SETTLE, 0);
            is_ours(true, "painted again");

            assert!(!normal_bar_was_asked_for());
            send(hwnd, normal_bar(), 0);
            is_ours(false, "asked for by a later launch");
            assert!(normal_bar_was_asked_for() && !normal_bar_was_asked_for());
            send(hwnd, SETTLE, 0);
            is_ours(false, "and it stays");
            DestroyWindow(hwnd).unwrap();
        }
    }

    /// Maximized on the upper of two screens and sent to the lower one, with
    /// a taskbar that hides itself.
    #[test]
    fn a_hidden_taskbar_takes_its_edge_and_never_the_page() {
        let screen = |top: i32| RECT {
            left: 0,
            top,
            right: 1920,
            bottom: top + 1080,
        };
        let sides = |page: RECT| [page.left, page.top, page.right, page.bottom];
        let lower = screen(1080);
        for (at, left) in [
            (ABE_LEFT, [2, 1080, 1920, 2160]),
            (ABE_TOP, [0, 1082, 1920, 2160]),
            (ABE_RIGHT, [0, 1080, 1918, 2160]),
            (ABE_BOTTOM, [0, 1080, 1920, 2158]),
        ] {
            let page = beside_the_taskbar(lower, lower, |edge| edge == at);
            assert_eq!(sides(page), left);
        }
        assert_eq!(
            sides(beside_the_taskbar(lower, lower, |_| false)),
            sides(lower)
        );
        // Taken for a window of the upper screen, nothing would be left.
        let page = beside_the_taskbar(lower, screen(0), |edge| edge == ABE_BOTTOM);
        assert_eq!(sides(page), sides(lower));
    }
}
