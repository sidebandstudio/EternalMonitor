//! The small window that is there while EternalMonitor is closed: the logo,
//! what happens, and the bar that began in the app. It opens before the app
//! goes and leaves when the app is back, or stays away for good when it is not
//! meant to come back. Nothing depends on it: without a window the update runs
//! the same, and it never outlives the helper.
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, BeginPaint, CreateFontIndirectW, CreateSolidBrush, DeleteObject,
    DrawTextW, EndPaint, FillRect, GetDC, GetMonitorInfoW, GetSysColor, InvalidateRect,
    MonitorFromPoint, MonitorFromWindow, ReleaseDC, SelectObject, SetBkColor, SetDIBitsToDevice,
    SetTextColor, BITMAPINFO, BITMAPINFOHEADER, CLEARTYPE_QUALITY, COLOR_HIGHLIGHT, COLOR_WINDOW,
    COLOR_WINDOWTEXT, DIB_RGB_COLORS, DT_CALCRECT, DT_NOPREFIX, DT_WORDBREAK, HBRUSH, HDC, HFONT,
    LOGFONTW, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
    MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT, SYS_COLOR_INDEX,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::UI::Accessibility::{NotifyWinEvent, HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::WindowWords;

/// Setup looks for a window of this class, hides its own while there is one,
/// and tells it how far it is.
pub const CLASS: PCWSTR = w!("EternalMonitorUpdating");
/// From Setup. `wParam` 1: Windows gave its permission. 2: the files are in
/// place. 3: Setup is done. [`MAY_ASK`].
const SETUP_STEP: u32 = WM_APP + 1;
/// From here to the next step Windows may ask about a driver.
const MAY_ASK: usize = 4;
/// From Setup. `wParam`: how much of the files is there, 0 to 1000.
const SETUP_FILES: u32 = WM_APP + 2;
/// From the helper. `wParam`: a [`Now`].
const HELPER_STEP: u32 = WM_APP + 10;
const HELPER_CLOSES: u32 = WM_APP + 11;

const TICK: usize = 1;
const TICK_MS: u32 = 15;
const FADE: Duration = Duration::from_millis(140);
/// How long the bar takes to reach most of where it is going.
const GLIDE: f32 = 0.35;
/// Where the bar ends while Setup works, and while the app opens.
const INSTALLED: f32 = 0.94;
const OPENING: f32 = 0.98;
/// Setup takes about this long, for a bar that moves even if Setup says
/// nothing.
const SETUP_TAKES: f32 = 13.0;

/// From then on the window no longer says that half a minute is enough. Counted
/// from when Setup may work.
const SLOW_AFTER: Duration = Duration::from_secs(40);
/// How often it looks for the question about a driver.
const LOOK_AGAIN: Duration = Duration::from_millis(500);

const WIDTH: f32 = 380.0;
const PAD: f32 = 22.0;
const LOGO: f32 = 44.0;
const BAR: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Now {
    /// The app closes, then Setup starts.
    Closes = 0,
    /// Setup runs, or Windows asks for permission first.
    Installs = 1,
    /// The app starts again.
    Opens = 2,
    /// It could not be started again.
    ByHand = 3,
}

impl Now {
    fn from(value: usize) -> Self {
        match value {
            1 => Self::Installs,
            2 => Self::Opens,
            3 => Self::ByHand,
            _ => Self::Closes,
        }
    }
}

/// The window, on a thread of its own. Dropping it closes it.
pub struct Window {
    window: isize,
    closed: mpsc::Receiver<()>,
}

impl Window {
    /// Opened over the app's window. `None` when Windows won't have one, or
    /// takes too long about it.
    pub fn open(words: WindowWords, host_pid: u32) -> Option<Self> {
        let (opened, window) = mpsc::channel();
        let (closing, closed) = mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("window".into())
            .spawn(move || {
                let _closing = closing;
                run(words, host_pid, &opened);
            })
            .ok()?;
        let window = window.recv_timeout(Duration::from_secs(3)).ok()?;
        Some(Self { window, closed })
    }

    pub fn now(&self, now: Now) {
        self.post(HELPER_STEP, now as usize);
    }

    fn post(&self, message: u32, value: usize) {
        let _ = unsafe { PostMessageW(self.hwnd(), message, WPARAM(value), LPARAM(0)) };
    }

    fn hwnd(&self) -> HWND {
        HWND(self.window as *mut c_void)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.post(HELPER_CLOSES, 0);
        // A moment to fade away; the process ends right after this.
        let _ = self.closed.recv_timeout(Duration::from_secs(1));
    }
}

/// Waits until `pid` shows a window of its own, at most `most`. `false` when
/// it did not, or has ended.
pub fn shows_a_window(pid: u32, most: Duration, ended: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < most {
        if main_window(pid).is_some() {
            return true;
        }
        if ended() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    false
}

/// The largest window `pid` shows.
fn main_window(pid: u32) -> Option<(HWND, RECT)> {
    struct Search {
        pid: u32,
        found: Option<(HWND, RECT)>,
    }
    fn area(rect: &RECT) -> i64 {
        i64::from(rect.right - rect.left) * i64::from(rect.bottom - rect.top)
    }
    unsafe extern "system" fn look(hwnd: HWND, search: LPARAM) -> BOOL {
        let search = unsafe { &mut *(search.0 as *mut Search) };
        let (mut pid, mut rect) = (0, RECT::default());
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == search.pid
                && IsWindowVisible(hwnd).as_bool()
                && !IsIconic(hwnd).as_bool()
                && GetWindowRect(hwnd, &mut rect).is_ok()
                // No menu, tooltip or helper window of the app.
                && rect.right - rect.left > 200
                && rect.bottom - rect.top > 200
                && search
                    .found
                    .as_ref()
                    .is_none_or(|(_, best)| area(&rect) > area(best))
            {
                search.found = Some((hwnd, rect));
            }
        }
        true.into()
    }
    let mut search = Search { pid, found: None };
    unsafe {
        let _ = EnumWindows(Some(look), LPARAM(&mut search as *mut Search as isize));
    }
    search.found
}

/// Whether Windows is asking somebody for permission right now.
fn windows_asks() -> bool {
    !running("consent.exe").is_empty()
}

/// Windows asks with this program before it installs a driver of a publisher
/// it doesn't know yet (pnpui.dll). It comes from the background, so it can
/// open behind other windows.
const ASKS_ABOUT_DRIVER: &str = "rundll32.exe";

/// That question. Others use the same program, so not one of `before`.
fn driver_question(before: &[u32]) -> Option<(HWND, RECT)> {
    running(ASKS_ABOUT_DRIVER)
        .into_iter()
        .filter(|pid| !before.contains(pid))
        .find_map(main_window)
}

/// Every process of the program `name`.
fn running(name: &str) -> Vec<u32> {
    let mut found = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return found;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let exe = entry.szExeFile;
            let length = exe.iter().position(|&c| c == 0).unwrap_or(exe.len());
            if String::from_utf16_lossy(&exe[..length]).eq_ignore_ascii_case(name) {
                found.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snapshot);
    }
    found
}

/// `0xRRGGBB`.
#[derive(Clone, Copy)]
struct Look {
    ground: u32,
    title: u32,
    text: u32,
    track: u32,
    bar: u32,
}

const OURS: Look = Look {
    ground: 0x0012_1214,
    title: 0x00F4_F4F5,
    text: 0x00A1_A1AA,
    track: 0x0029_292E,
    bar: 0x00E8_FF47,
};

impl Look {
    /// Windows' own colours where somebody chose high contrast.
    fn now() -> Self {
        let mut contrast = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        let read = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                Some((&mut contrast as *mut HIGHCONTRASTW).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        if read.is_err() || !contrast.dwFlags.contains(HCF_HIGHCONTRASTON) {
            return OURS;
        }
        let color = |index: SYS_COLOR_INDEX| swap(unsafe { GetSysColor(index) });
        let (ground, text) = (color(COLOR_WINDOW), color(COLOR_WINDOWTEXT));
        Self {
            ground,
            title: text,
            text,
            track: mix(ground, text, 0.25),
            bar: color(COLOR_HIGHLIGHT),
        }
    }
}

/// Between `0xRRGGBB` and Windows' `0xBBGGRR`.
fn swap(color: u32) -> u32 {
    (color & 0xFF) << 16 | color & 0xFF00 | color >> 16 & 0xFF
}

fn mix(from: u32, to: u32, much: f32) -> u32 {
    let part = |shift: u32| {
        let (from, to) = ((from >> shift & 0xFF) as f32, (to >> shift & 0xFF) as f32);
        ((from + (to - from) * much).round() as u32) << shift
    };
    part(16) | part(8) | part(0)
}

/// The bar, each pixel `0xRRGGBB`: round ends, and `done` of it filled from
/// the side a text starts on.
fn bar_pixels(width: usize, height: usize, done: f32, from_right: bool, look: Look) -> Vec<u32> {
    let (w, h) = (width as f32, height as f32);
    let radius = h / 2.0;
    // How much of the pixel is inside a bar with round ends from 0 to `end`.
    let inside = |x: f32, y: f32, end: f32| {
        let center = x.clamp(radius.min(end / 2.0), (end - radius).max(end / 2.0));
        let away = ((x - center).powi(2) + (y - radius).powi(2)).sqrt();
        (radius - away + 0.5).clamp(0.0, 1.0)
    };
    // Never less than a dot.
    let filled = (w * done.clamp(0.0, 1.0)).max(h);
    let mut pixels = Vec::with_capacity(width * height);
    for row in 0..height {
        for column in 0..width {
            let (x, y) = (column as f32 + 0.5, row as f32 + 0.5);
            let along = if from_right { w - x } else { x };
            let color = mix(look.ground, look.track, inside(along, y, w));
            pixels.push(mix(color, look.bar, inside(along, y, filled)));
        }
    }
    pixels
}

/// A font for the texts of this language: ours where it has the letters.
fn font(words: &WindowWords, size: f32, bold: bool, scale: f32) -> HFONT {
    let ours = [&words.title, &words.body, &words.asks].iter().all(|text| {
        text.chars()
            .all(|c| c < '\u{530}' || ('\u{2010}'..'\u{2040}').contains(&c))
    });
    let face = match (ours, bold) {
        (true, true) => "Geist SemiBold",
        (true, false) => "Geist",
        (false, true) => "Segoe UI Semibold",
        (false, false) => "Segoe UI",
    };
    let mut font = LOGFONTW {
        lfHeight: -(size * scale).round() as i32,
        lfWeight: if bold { 600 } else { 400 },
        lfQuality: CLEARTYPE_QUALITY,
        ..Default::default()
    };
    for (place, letter) in font.lfFaceName.iter_mut().zip(face.encode_utf16()) {
        *place = letter;
    }
    unsafe { CreateFontIndirectW(&font) }
}

fn load_our_fonts() {
    for font in [
        &include_bytes!("../../host/assets/fonts/Geist-Regular.ttf")[..],
        &include_bytes!("../../host/assets/fonts/Geist-SemiBold.ttf")[..],
    ] {
        let count = 0u32;
        // Only this process sees them, and Windows forgets them with it.
        unsafe {
            AddFontMemResourceEx(font.as_ptr().cast(), font.len() as u32, None, &count);
        }
    }
}

/// The logo at the size it is drawn in, or a little larger.
fn logo(size: i32) -> Option<HICON> {
    const ICO: &[u8] = include_bytes!("../../host/assets/icon.ico");
    let number = |at: usize, bytes: usize| {
        ICO.get(at..at + bytes).map(|part| {
            part.iter()
                .rev()
                .fold(0usize, |value, &byte| value << 8 | usize::from(byte))
        })
    };
    let mut best: Option<(usize, usize, usize)> = None;
    for index in 0..number(4, 2)? {
        let entry = 6 + 16 * index;
        let width = match number(entry, 1)? {
            0 => 256,
            width => width,
        };
        let there = (width, number(entry + 12, 4)?, number(entry + 8, 4)?);
        let enough = |width: usize| width >= size as usize;
        let better = best.is_none_or(|(before, ..)| match (enough(width), enough(before)) {
            (true, true) => width < before,
            (is, was) => is && !was || is == was && width > before,
        });
        if better {
            best = Some(there);
        }
    }
    let (_, at, bytes) = best?;
    let image = ICO.get(at..at + bytes)?;
    unsafe { CreateIconFromResourceEx(image, true, 0x0003_0000, size, size, LR_DEFAULTCOLOR) }.ok()
}

/// Every size, in the pixels of the screen it is on.
struct Layout {
    scale: f32,
    size: SIZE,
    logo: RECT,
    /// Room for the longest of the texts.
    texts: RECT,
    bar: RECT,
}

struct State {
    words: WindowWords,
    look: Look,
    moves: bool,
    layout: Layout,
    fonts: (HFONT, HFONT),
    logo: Option<HICON>,
    ground: HBRUSH,
    title: HWND,
    body: HWND,
    now: Now,
    asks: bool,
    looked: Option<Instant>,
    /// It takes longer than it says. Stays so.
    slow: bool,
    /// Setup says that Windows may ask about a driver.
    driver: bool,
    /// Programs that were open before the update and may ask about nothing.
    before: Vec<u32>,
    looked_for_question: Instant,
    /// The question about a driver that this window made room for.
    question: Option<isize>,
    /// Windows gave its permission, or Setup said that it works.
    allowed: Option<Instant>,
    /// What Setup says it has done.
    files: Option<f32>,
    shown: f32,
    drawn: Instant,
    opened: Instant,
    closing: Option<Instant>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Runs `with` on the window's state, unless it is in use: Windows calls back
/// into the window while it changes it.
fn with_state<T>(with: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|state| Some(with(state.try_borrow_mut().ok()?.as_mut()?)))
}

fn text_height(text: &str, font: HFONT, width: i32) -> i32 {
    let mut letters: Vec<u16> = text.encode_utf16().collect();
    let mut rect = RECT {
        right: width,
        ..Default::default()
    };
    unsafe {
        let screen = GetDC(None);
        let before = SelectObject(screen, font);
        DrawTextW(
            screen,
            &mut letters,
            &mut rect,
            DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
        );
        SelectObject(screen, before);
        ReleaseDC(None, screen);
    }
    rect.bottom
}

/// As high as the longest of the texts needs, so nothing jumps.
fn lay_out(words: &WindowWords, fonts: (HFONT, HFONT), scale: f32) -> Layout {
    let px = |length: f32| (length * scale).round() as i32;
    let (width, pad, logo, gap) = (px(WIDTH), px(PAD), px(LOGO), px(16.0));
    let column = width - 2 * pad - logo - gap;
    let highest = |texts: &[&String], font| {
        let heights = texts.iter().map(|text| text_height(text, font, column));
        heights.max().unwrap_or_default()
    };
    let title = highest(
        &[&words.title, &words.asks, &words.opens, &words.by_hand],
        fonts.0,
    );
    let body = highest(&[words.line(), &words.slow, &words.driver], fonts.1);
    let texts = title + px(4.0) + body;
    let block = texts.max(logo);
    let left = if words.right_to_left {
        pad
    } else {
        pad + logo + gap
    };
    let logo_left = if words.right_to_left {
        width - pad - logo
    } else {
        pad
    };
    let bar = pad + block + px(18.0);
    let rect = |left, top, width, height| RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    Layout {
        scale,
        size: SIZE {
            cx: width,
            cy: bar + px(BAR) + pad,
        },
        logo: rect(logo_left, pad + (block - logo) / 2, logo, logo),
        texts: rect(left, pad, column, block),
        bar: rect(pad, bar, width - 2 * pad, px(BAR)),
    }
}

impl Layout {
    /// Where the two texts go: right under each other, beside the middle of
    /// the logo.
    fn places(&self, says: (&str, &str), fonts: (HFONT, HFONT)) -> (RECT, RECT) {
        let room = self.texts;
        let column = room.right - room.left;
        let height = |text: &str, font| match text {
            "" => 0,
            text => text_height(text, font, column),
        };
        let (title, body) = (height(says.0, fonts.0), height(says.1, fonts.1));
        let gap = if body > 0 {
            (4.0 * self.scale).round() as i32
        } else {
            0
        };
        let top = room.top + (room.bottom - room.top - title - gap - body) / 2;
        let row = |top, height| RECT {
            top,
            bottom: top + height,
            ..room
        };
        (row(top, title), row(top + title + gap, body))
    }
}

impl WindowWords {
    fn line(&self) -> &String {
        if self.stays_closed {
            &self.closing
        } else {
            &self.body
        }
    }
}

impl State {
    fn says(&self) -> (&str, &str) {
        let line = match (self.driver, self.slow) {
            (true, _) => &self.words.driver,
            (_, true) => &self.words.slow,
            _ => self.words.line(),
        };
        match self.now {
            Now::Installs if self.asks => (&self.words.asks, line),
            Now::Closes | Now::Installs => (&self.words.title, line),
            Now::Opens => (&self.words.opens, ""),
            Now::ByHand => (&self.words.by_hand, ""),
        }
    }

    /// The window's name, which screen readers say when a text changes: what
    /// is new.
    fn name(&self) -> &str {
        match self.says() {
            (_, line) if (self.slow || self.driver) && !self.asks && !line.is_empty() => line,
            (title, _) => title,
        }
    }

    /// `true` when it just became slow.
    fn becomes_slow(&mut self) -> bool {
        let works = self.now == Now::Closes || self.now == Now::Installs && !self.asks;
        let since = self.allowed.unwrap_or(self.opened);
        let becomes = works && !self.slow && since.elapsed() >= SLOW_AFTER;
        self.slow |= becomes;
        becomes && !self.driver
    }

    /// The question about a driver, once for each.
    fn new_question(&mut self) -> Option<(HWND, RECT)> {
        if !self.driver || self.looked_for_question.elapsed() < LOOK_AGAIN {
            return None;
        }
        self.looked_for_question = Instant::now();
        let found = driver_question(&self.before)?;
        let new = self.question.replace(found.0 .0 as isize) != Some(found.0 .0 as isize);
        new.then_some(found)
    }

    /// Where the bar is heading.
    fn target(&self) -> f32 {
        match self.now {
            Now::Closes => crate::DOWNLOADED,
            Now::Installs => {
                let Some(allowed) = self.allowed else {
                    return crate::DOWNLOADED + 0.02;
                };
                let took = allowed.elapsed().as_secs_f32();
                let guess = 0.9 * (1.0 - (-took / SETUP_TAKES).exp());
                let done = self.files.map_or(guess, |files| guess.max(files * 0.9));
                crate::DOWNLOADED + (INSTALLED - crate::DOWNLOADED) * done
            }
            Now::Opens if self.words.stays_closed || self.closing.is_some() => 1.0,
            Now::Opens => OPENING,
            Now::ByHand => 1.0,
        }
    }

    /// `true` when the texts changed.
    fn tick(&mut self) -> bool {
        let slow = self.becomes_slow();
        let passed = self.drawn.elapsed().as_secs_f32().min(0.1);
        self.drawn = Instant::now();
        let target = self.target().max(self.shown);
        self.shown = if self.moves {
            self.shown + (target - self.shown) * (1.0 - (-passed * 3.0 / GLIDE).exp())
        } else {
            target
        };
        if self.now != Now::Installs
            || self.files.is_some()
            || self
                .looked
                .is_some_and(|at| at.elapsed() < Duration::from_millis(150))
        {
            return slow;
        }
        self.looked = Some(Instant::now());
        let asked = std::mem::replace(&mut self.asks, windows_asks());
        // Without a question Setup is at work after a moment too.
        let waited = self.opened.elapsed() > Duration::from_secs(4);
        if self.allowed.is_none() && !self.asks && (asked || waited) {
            self.allowed = Some(Instant::now());
        }
        slow || asked != self.asks
    }

    fn step(&mut self, now: Now) {
        if now == Now::Installs && self.now != now {
            self.opened = Instant::now();
        }
        self.now = now;
        self.asks &= now == Now::Installs;
        self.driver &= now == Now::Installs;
    }

    fn alpha(&self) -> u8 {
        let part = |since: Instant| (since.elapsed().as_secs_f32() / FADE.as_secs_f32()).min(1.0);
        match self.closing {
            _ if !self.moves => 255,
            Some(since) => ((1.0 - part(since)) * 255.0) as u8,
            None => 255,
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn run(words: WindowWords, host_pid: u32, opened: &mpsc::Sender<isize>) {
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        load_our_fonts();
        let app = main_window(host_pid);
        let monitor = match app {
            Some((hwnd, _)) => MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
            None => MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY),
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let scale = scale_at(info.rcMonitor);
        let fonts = (
            font(&words, 15.0, true, scale),
            font(&words, 13.0, false, scale),
        );
        let layout = lay_out(&words, fonts, scale);
        let over = app.map_or(info.rcWork, |(_, rect)| rect);
        let at = middle(over, info.rcWork, layout.size);
        let look = Look::now();
        let instance: HINSTANCE = match GetModuleHandleW(None) {
            Ok(module) => module.into(),
            Err(_) => return,
        };
        let icon = logo((32.0 * scale) as i32).unwrap_or_default();
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: icon,
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return;
        }
        let name = wide(&words.title);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_LAYERED,
            CLASS,
            PCWSTR(name.as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            at.x,
            at.y,
            layout.size.cx,
            layout.size.cy,
            None,
            None,
            instance,
            None,
        ) else {
            return;
        };
        round_corners(hwnd);
        let text = |text: &str, place: RECT, font: HFONT| {
            let text = wide(text);
            // Right to left, a text starts on the right.
            let from_right = if words.right_to_left {
                WS_EX_RTLREADING | WS_EX_RIGHT
            } else {
                WINDOW_EX_STYLE(0)
            };
            // SS_NOPREFIX
            let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(0x80);
            let made = CreateWindowExW(
                from_right,
                w!("STATIC"),
                PCWSTR(text.as_ptr()),
                style,
                place.left,
                place.top,
                place.right - place.left,
                place.bottom - place.top,
                hwnd,
                None,
                instance,
                None,
            )
            .unwrap_or_default();
            SendMessageW(made, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(0));
            made
        };
        let places = layout.places((&words.title, words.line()), fonts);
        let (title, body) = (
            text(&words.title, places.0, fonts.0),
            text(words.line(), places.1, fonts.1),
        );
        let mut animates = BOOL(1);
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut animates as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let now = Instant::now();
        let logo = logo(layout.logo.right - layout.logo.left);
        STATE.with(|state| {
            *state.borrow_mut() = Some(State {
                words,
                look,
                moves: animates.as_bool(),
                layout,
                fonts,
                logo,
                ground: CreateSolidBrush(COLORREF(swap(look.ground))),
                title,
                body,
                now: Now::Closes,
                asks: false,
                looked: None,
                slow: false,
                driver: false,
                before: running(ASKS_ABOUT_DRIVER),
                looked_for_question: now,
                question: None,
                allowed: None,
                files: None,
                shown: crate::DOWNLOADED,
                drawn: now,
                opened: now,
                closing: None,
            });
        });
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        // In front, so that the question Windows asks opens in front too.
        let _ = SetForegroundWindow(hwnd);
        let _ = windows::Win32::Graphics::Gdi::UpdateWindow(hwnd);
        SetTimer(hwnd, TICK, TICK_MS, None);
        if opened.send(hwnd.0 as isize).is_err() {
            // The helper has given up on it.
            let _ = DestroyWindow(hwnd);
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

/// How large things are on the monitor at `screen`: what a window there, never
/// shown, is told.
fn scale_at(screen: RECT) -> f32 {
    let dpi = unsafe {
        let probe = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            None,
            WS_POPUP,
            screen.left + 1,
            screen.top + 1,
            1,
            1,
            None,
            None,
            None,
            None,
        );
        probe.map_or(96, |hwnd| {
            let dpi = GetDpiForWindow(hwnd);
            let _ = DestroyWindow(hwnd);
            dpi
        })
    };
    dpi.max(96) as f32 / 96.0
}

/// In the middle of `over`, and all of it inside `screen`.
fn middle(over: RECT, screen: RECT, size: SIZE) -> POINT {
    let along = |from: i32, to: i32, low: i32, high: i32, size: i32| {
        ((from + to - size) / 2).min(high - size).max(low)
    };
    POINT {
        x: along(over.left, over.right, screen.left, screen.right, size.cx),
        y: along(over.top, over.bottom, screen.top, screen.bottom, size.cy),
    }
}

/// Where the window goes so that all of `question` can be seen: beside it, or
/// where it is when they don't meet or there is no room.
fn beside(ours: RECT, question: RECT, screen: RECT, gap: i32) -> POINT {
    let stays = POINT {
        x: ours.left,
        y: ours.top,
    };
    let meet = ours.left < question.right
        && question.left < ours.right
        && ours.top < question.bottom
        && question.top < ours.bottom;
    let (width, height) = (ours.right - ours.left, ours.bottom - ours.top);
    let x = stays.x.min(screen.right - width).max(screen.left);
    let y = stays.y.min(screen.bottom - height).max(screen.top);
    let (above, below) = (question.top - gap - height, question.bottom + gap);
    let (before, after) = (question.left - gap - width, question.right + gap);
    match () {
        _ if !meet => stays,
        _ if above >= screen.top => POINT { x, y: above },
        _ if below + height <= screen.bottom => POINT { x, y: below },
        _ if before >= screen.left => POINT { x: before, y },
        _ if after + width <= screen.right => POINT { x: after, y },
        _ => stays,
    }
}

/// Windows asks about a driver: this window moves beside the question and
/// behind it, and passes the keyboard on if it has it.
fn make_room(hwnd: HWND, (question, there): (HWND, RECT)) {
    unsafe {
        let mut ours = RECT::default();
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let monitor = MonitorFromWindow(question, MONITOR_DEFAULTTONEAREST);
        if GetWindowRect(hwnd, &mut ours).is_err() || !GetMonitorInfoW(monitor, &mut info).as_bool()
        {
            return;
        }
        let had_keyboard = GetForegroundWindow() == hwnd;
        let at = beside(ours, there, info.rcWork, 12);
        let _ = SetWindowPos(
            hwnd,
            question,
            at.x,
            at.y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
        if had_keyboard {
            let _ = SetForegroundWindow(question);
        }
    }
}

/// Windows 11 rounds the corners when asked; Windows 10 has none.
fn round_corners(hwnd: HWND) {
    type SetAttribute = unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> i32;
    const CORNERS: u32 = 33; // DWMWA_WINDOW_CORNER_PREFERENCE
    const ROUND: u32 = 2; // DWMWCP_ROUND
    unsafe {
        let Ok(dwm) = LoadLibraryExW(w!("dwmapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else {
            return;
        };
        if let Some(set) = GetProcAddress(dwm, windows::core::s!("DwmSetWindowAttribute")) {
            let set: SetAttribute = std::mem::transmute(set);
            set(hwnd, CORNERS, (&ROUND as *const u32).cast(), 4);
        }
    }
}

fn move_to(text: HWND, place: RECT) {
    let (width, height) = (place.right - place.left, place.bottom - place.top);
    unsafe {
        let _ = MoveWindow(text, place.left, place.top, width, height, true);
        let _ = InvalidateRect(text, None, true);
    }
}

/// Writes what the window says now, and lets screen readers say it.
fn write_texts(hwnd: HWND) {
    let Some((title, body, says, places, name)) = with_state(|state| {
        let (first, second) = state.says();
        let places = state.layout.places((first, second), state.fonts);
        let says = (wide(first), wide(second));
        (state.title, state.body, says, places, wide(state.name()))
    }) else {
        return;
    };
    unsafe {
        let _ = SetWindowTextW(title, PCWSTR(says.0.as_ptr()));
        let _ = SetWindowTextW(body, PCWSTR(says.1.as_ptr()));
        move_to(title, places.0);
        move_to(body, places.1);
        // The window is named by what is new, read out as an alert.
        let _ = SetWindowTextW(hwnd, PCWSTR(name.as_ptr()));
        NotifyWinEvent(EVENT_SYSTEM_ALERT, hwnd, OBJID_WINDOW.0, 0);
    }
}

fn paint(hwnd: HWND, state: &State) {
    let layout = &state.layout;
    let bar = layout.bar;
    let (width, height) = (bar.right - bar.left, bar.bottom - bar.top);
    let pixels = bar_pixels(
        width as usize,
        height as usize,
        state.shown,
        state.words.right_to_left,
        state.look,
    );
    let bitmap = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // The first row is the top one.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let screen: HDC = BeginPaint(hwnd, &mut paint);
        // All but the bar, which would flicker.
        for (top, bottom) in [(0, bar.top), (bar.bottom, layout.size.cy)] {
            let strip = RECT {
                left: 0,
                top,
                right: layout.size.cx,
                bottom,
            };
            FillRect(screen, &strip, state.ground);
        }
        for (left, right) in [(0, bar.left), (bar.right, layout.size.cx)] {
            let side = RECT { left, right, ..bar };
            FillRect(screen, &side, state.ground);
        }
        SetDIBitsToDevice(
            screen,
            bar.left,
            bar.top,
            width as u32,
            height as u32,
            0,
            0,
            0,
            height as u32,
            pixels.as_ptr().cast(),
            &bitmap,
            DIB_RGB_COLORS,
        );
        if let Some(logo) = state.logo {
            let place = layout.logo;
            let size = place.right - place.left;
            let _ = DrawIconEx(
                screen, place.left, place.top, logo, size, size, 0, None, DI_NORMAL,
            );
        }
        let _ = EndPaint(hwnd, &paint);
    }
}

/// The window came to a screen of another scale, or its screen went away with
/// the iPad.
fn move_to_its_screen(hwnd: HWND) {
    unsafe {
        let here = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        let lost = here.is_invalid();
        let monitor = if lost {
            MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY)
        } else {
            here
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let scale = if lost {
            scale_at(info.rcMonitor)
        } else {
            GetDpiForWindow(hwnd) as f32 / 96.0
        };
        let moved = with_state(|state| {
            if !lost && scale == state.layout.scale {
                return None;
            }
            let old = state.fonts;
            state.fonts = (
                font(&state.words, 15.0, true, scale),
                font(&state.words, 13.0, false, scale),
            );
            state.layout = lay_out(&state.words, state.fonts, scale);
            state.logo = logo(state.layout.logo.right - state.layout.logo.left);
            let places = state.layout.places(state.says(), state.fonts);
            let texts = [
                (state.title, places.0, state.fonts.0),
                (state.body, places.1, state.fonts.1),
            ];
            Some((texts, state.layout.size, old))
        });
        let Some((texts, size, old)) = moved.flatten() else {
            return;
        };
        for (text, place, font) in texts {
            SendMessageW(text, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
            move_to(text, place);
        }
        let _ = DeleteObject(old.0);
        let _ = DeleteObject(old.1);
        let mut over = RECT::default();
        if lost || GetWindowRect(hwnd, &mut over).is_err() {
            over = info.rcWork;
        }
        let at = middle(over, info.rcWork, size);
        let _ = MoveWindow(hwnd, at.x, at.y, size.cx, size.cy, true);
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                if with_state(|state| paint(hwnd, state)).is_some() {
                    return LRESULT(0);
                }
            }
            WM_CTLCOLORSTATIC => {
                let brush = with_state(|state| {
                    let screen = HDC(wparam.0 as *mut c_void);
                    let color = if lparam.0 == state.title.0 as isize {
                        state.look.title
                    } else {
                        state.look.text
                    };
                    SetTextColor(screen, COLORREF(swap(color)));
                    SetBkColor(screen, COLORREF(swap(state.look.ground)));
                    state.ground
                });
                if let Some(brush) = brush {
                    return LRESULT(brush.0 as isize);
                }
            }
            // It can be dragged by any of it.
            WM_NCHITTEST => return LRESULT(HTCAPTION as isize),
            // Closing it would only hide what goes on.
            WM_CLOSE => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
                return LRESULT(0);
            }
            WM_DPICHANGED | WM_DISPLAYCHANGE => {
                move_to_its_screen(hwnd);
                return LRESULT(0);
            }
            WM_TIMER => {
                if let Some(question) = with_state(State::new_question).flatten() {
                    make_room(hwnd, question);
                }
                let drawn = with_state(|state| {
                    let changed = state.tick();
                    let gone = state
                        .closing
                        .is_some_and(|since| !state.moves || since.elapsed() >= FADE);
                    (changed, gone, state.alpha(), state.layout.bar)
                });
                if let Some((changed, gone, alpha, bar)) = drawn {
                    if gone {
                        let _ = DestroyWindow(hwnd);
                        return LRESULT(0);
                    }
                    if changed {
                        write_texts(hwnd);
                    }
                    if alpha < 255 {
                        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
                    }
                    let _ = InvalidateRect(hwnd, Some(&bar), false);
                }
                return LRESULT(0);
            }
            SETUP_STEP | SETUP_FILES => {
                let changed = with_state(|state| {
                    if state.now != Now::Installs {
                        return false;
                    }
                    state.allowed.get_or_insert_with(Instant::now);
                    let files = match message {
                        SETUP_FILES => wparam.0.min(1000) as f32 / 1000.0,
                        _ if wparam.0 >= 3 => 1.0,
                        _ => 0.0,
                    };
                    state.files = Some(state.files.unwrap_or(0.0).max(files));
                    let asked = std::mem::take(&mut state.asks);
                    let could_ask = state.driver;
                    if message == SETUP_STEP {
                        state.driver = wparam.0 == MAY_ASK;
                    }
                    // After that step half a minute has nothing to do with it.
                    state.slow |= could_ask;
                    asked || could_ask != state.driver
                });
                if changed == Some(true) {
                    write_texts(hwnd);
                }
                return LRESULT(0);
            }
            HELPER_STEP => {
                with_state(|state| state.step(Now::from(wparam.0)));
                write_texts(hwnd);
                return LRESULT(0);
            }
            HELPER_CLOSES => {
                with_state(|state| {
                    state.closing.get_or_insert_with(Instant::now);
                });
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_fills_from_the_side_a_text_starts_on() {
        let (width, height) = (100, 6);
        let filled = |done, from_right| {
            let pixels = bar_pixels(width, height, done, from_right, OURS);
            // Along the middle.
            pixels[3 * width..4 * width]
                .iter()
                .map(|&pixel| pixel == OURS.bar)
                .collect::<Vec<_>>()
        };
        let half = filled(0.5, false);
        assert!(half[10] && half[45] && !half[55] && !half[90]);
        let half = filled(0.5, true);
        assert!(!half[10] && !half[45] && half[55] && half[90]);
        assert!(filled(1.0, false)[95]);
        assert_eq!(
            bar_pixels(width, height, 1.0, false, OURS)[0],
            mix(mix(OURS.ground, OURS.track, corner()), OURS.bar, corner())
        );
    }

    /// How much of the first pixel is inside the round end.
    fn corner() -> f32 {
        let away = (2.5f32.powi(2) * 2.0).sqrt();
        (3.0 - away + 0.5).clamp(0.0, 1.0)
    }

    #[test]
    fn it_stays_on_the_screen() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let size = SIZE { cx: 380, cy: 130 };
        let app = |left, top| RECT {
            left,
            top,
            right: left + 820,
            bottom: top + 640,
        };
        let at = middle(app(100, 100), screen, size);
        assert_eq!((at.x, at.y), (320, 355));
        let at = middle(app(-800, 900), screen, size);
        assert_eq!((at.x, at.y), (0, 910));
    }

    #[test]
    fn it_makes_room_for_a_question() {
        let rect = |left, top, width, height| RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };
        let screen = rect(0, 0, 1920, 1040);
        let to = |ours, question, screen| {
            let at = beside(ours, question, screen, 12);
            (at.x, at.y)
        };
        let ours = rect(770, 455, 380, 130);
        // Above, below, and to a side where neither has room.
        assert_eq!(to(ours, rect(700, 400, 520, 260), screen), (770, 258));
        assert_eq!(to(ours, rect(700, 100, 520, 460), screen), (770, 572));
        assert_eq!(to(ours, rect(700, 100, 520, 900), screen), (308, 455));
        assert_eq!(to(ours, rect(300, 100, 520, 900), screen), (832, 455));
        // It is not in the way, or there is no room at all.
        assert_eq!(to(ours, rect(100, 100, 520, 260), screen), (770, 455));
        assert_eq!(to(ours, rect(0, 0, 1920, 1040), screen), (770, 455));
        // A screen to the left of the first one.
        let left = rect(-1920, 0, 1920, 1040);
        let there = rect(-1220, 400, 520, 260);
        assert_eq!(to(rect(-1150, 455, 380, 130), there, left), (-1150, 258));
    }

    #[test]
    fn the_texts_stay_together_in_the_middle() {
        let room = RECT {
            left: 80,
            top: 20,
            right: 350,
            bottom: 120,
        };
        let layout = Layout {
            scale: 1.0,
            size: SIZE::default(),
            logo: RECT::default(),
            texts: room,
            bar: RECT::default(),
        };
        let fonts = (HFONT::default(), HFONT::default());
        let (title, body) = layout.places(("Updating", "About half a minute."), fonts);
        assert_eq!(body.top - title.bottom, 4);
        assert!((title.top - room.top - (room.bottom - body.bottom)).abs() <= 1);
        let (alone, _) = layout.places(("Opening", ""), fonts);
        assert!((alone.top - room.top - (room.bottom - alone.bottom)).abs() <= 1);
    }

    #[test]
    fn it_speaks_of_a_driver_only_while_setup_says_so() {
        let words = WindowWords::default();
        let Some(window) = Window::open(words.clone(), 0) else {
            return;
        };
        let name = || {
            let mut text = [0u16; 200];
            unsafe {
                let length = GetWindowTextW(window.hwnd(), &mut text) as usize;
                String::from_utf16_lossy(&text[..length])
            }
        };
        let after = |step| {
            window.post(SETUP_STEP, step);
            std::thread::sleep(Duration::from_millis(200));
            name()
        };
        // Not before Setup runs, whatever it says.
        assert_eq!(after(MAY_ASK), words.title);
        window.now(Now::Installs);
        assert_eq!(after(1), words.title);
        assert_eq!(after(2), words.title);
        assert_eq!(after(MAY_ASK), words.driver);
        // And half a minute is not promised again.
        assert_eq!(after(2), words.slow);
        assert_eq!(after(3), words.slow);
        window.now(Now::Opens);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(name(), words.opens);
    }

    #[test]
    fn it_opens_says_every_step_and_closes() {
        let words = WindowWords {
            right_to_left: true,
            ..WindowWords::default()
        };
        // A session without a desktop has none.
        let Some(window) = Window::open(words, 0) else {
            return;
        };
        for now in [Now::Closes, Now::Installs, Now::Opens, Now::ByHand] {
            window.now(now);
        }
        let hwnd = window.window;
        window.post(SETUP_FILES, 500);
        drop(window);
        assert!(!unsafe { IsWindow(HWND(hwnd as *mut c_void)) }.as_bool());
    }
}
