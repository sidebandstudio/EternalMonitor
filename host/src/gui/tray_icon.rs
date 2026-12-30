//! The icon next to the clock: its picture, its tooltip and its hints. A
//! notification-area icon with a balloon works for an unpackaged app (toasts
//! need a registered app ID), and Windows 10 and 11 show the balloon as a
//! regular notification.

use std::time::Instant;

use parking_lot::Mutex;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconGetRect, Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_REALTIME,
    NIF_SHOWTIP, NIF_TIP, NIIF_LARGE_ICON, NIIF_RESPECT_QUIET_TIME, NIIF_USER, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, NOTIFYICON_VERSION_4,
    NOTIFY_ICON_DATA_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, DrawIconEx, GetSystemMetrics, LoadIconW, DI_NORMAL, HICON,
    ICONINFO, IDI_APPLICATION, SM_CXSMICON,
};

use crate::gui::theme::DANGER;
use crate::gui::tray::IconStatus;

const ICON_ID: u32 = 1;
const TOOLTIP: &str = crate::build_identity::NAME;
// Take or publish window handles here, then call the shell outside the lock.
static ICONS: Mutex<Icons> = parking_lot::const_mutex(Icons {
    shutdown: false,
    tray_enabled: false,
    tray: None,
    last_tray_attempt: None,
    camera_on: false,
});

struct Icons {
    shutdown: bool,
    tray_enabled: bool,
    tray: Option<isize>,
    last_tray_attempt: Option<Instant>,
    /// The tray icon has the camera's red dot.
    camera_on: bool,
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

pub(super) fn shutdown() {
    ICONS.lock().shutdown = true;
}

pub(super) fn enable_tray() {
    let mut icons = ICONS.lock();
    if !icons.shutdown {
        icons.tray_enabled = true;
    }
}

pub(super) fn disable_tray() {
    let tray = {
        let mut icons = ICONS.lock();
        icons.tray_enabled = false;
        icons.last_tray_attempt = None;
        icons.tray.take()
    };
    if let Some(hwnd) = tray {
        delete_icon(HWND(hwnd as _));
    }
}

pub(super) fn refresh_tray(hwnd: HWND, callback: u32, taskbar_created: bool) -> IconStatus {
    {
        let mut icons = ICONS.lock();
        if icons.shutdown || !icons.tray_enabled {
            return IconStatus::Disabled;
        }
        if taskbar_created {
            // Explorer discarded the old icon.
            icons.tray = None;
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
    icons.camera_on = false;
    IconStatus::Available
}

pub(super) fn has_tray_icon() -> bool {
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
pub(super) fn tray_icon_rect() -> Option<RECT> {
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
pub(super) fn set_tray_tooltip(on: bool) {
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

/// A red dot on the tray icon while a device's camera is on.
pub(super) fn show_camera(on: bool) {
    let Some(hwnd) = tray_icon() else { return };
    if std::mem::replace(&mut ICONS.lock().camera_on, on) == on {
        return;
    }
    let mut data = icon_data(hwnd);
    data.uFlags = NIF_ICON;
    // The shell copies the icon.
    let shown = unsafe {
        app_icon().and_then(|icon| {
            if !on {
                data.hIcon = icon;
                return Shell_NotifyIconW(NIM_MODIFY, &data).ok();
            }
            data.hIcon = with_red_dot(icon)?;
            let shown = Shell_NotifyIconW(NIM_MODIFY, &data).ok();
            let _ = DestroyIcon(data.hIcon);
            shown
        })
    };
    if let Err(error) = shown {
        tracing::warn!(%error, on, "Could not show the camera on the system tray icon");
    }
}

/// The icon as the taskbar shows it, with a dot in the lower right corner.
unsafe fn with_red_dot(icon: HICON) -> windows::core::Result<HICON> {
    let side = GetSystemMetrics(SM_CXSMICON).max(16);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let picture = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
    // The picture's own transparency counts, not the mask's.
    let mask = CreateBitmap(side, side, 1, 1, None);
    let dc = CreateCompatibleDC(None);
    let before = SelectObject(dc, picture);
    let drawn = DrawIconEx(dc, 0, 0, icon, side, side, 0, None, DI_NORMAL);
    let _ = GdiFlush();
    let pixels = std::slice::from_raw_parts_mut(bits.cast::<[u8; 4]>(), (side * side) as usize);
    for (at, pixel) in (0..).zip(pixels) {
        add_dot(pixel, at % side, at / side, side);
    }
    SelectObject(dc, before);
    let made = drawn.and_then(|()| {
        CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            hbmMask: mask,
            hbmColor: picture,
            ..Default::default()
        })
    });
    let _ = DeleteDC(dc);
    let _ = DeleteObject(mask);
    let _ = DeleteObject(picture);
    made
}

/// One pixel, in blue, green, red and how solid it is, with the dot over
/// it. A clear ring keeps the dot apart from the picture.
fn add_dot(pixel: &mut [u8; 4], x: i32, y: i32, side: i32) {
    let radius = side as f32 * 0.27;
    let far = |at: i32| at as f32 + 0.5 - (side as f32 - radius);
    let from_middle = far(x).hypot(far(y));
    // How much of the pixel is inside a circle around it.
    let inside = |radius: f32| (radius - from_middle + 0.5).clamp(0.0, 1.0);
    let (dot, kept) = (inside(radius), 1.0 - inside(radius + side as f32 / 16.0));
    let colour = [DANGER.b(), DANGER.g(), DANGER.r(), 255];
    for (value, dots) in pixel.iter_mut().zip(colour) {
        *value = (f32::from(*value) * kept + f32::from(dots) * dot).round() as u8;
    }
    // An icon has its full colour in a half clear pixel. A drawn one has
    // half of it.
    let solid = u16::from(pixel[3]).max(1);
    for value in &mut pixel[..3] {
        *value = (u16::from(*value) * 255 / solid).min(255) as u8;
    }
}

pub(super) fn show_tray_hint(title: &str, body: &str) {
    let Some(hwnd) = tray_icon() else { return };
    match unsafe { balloon(hwnd, title, body, NIF_INFO | NIF_REALTIME) } {
        Ok(true) => {}
        Ok(false) => tracing::warn!("Could not show the system tray hint"),
        Err(error) => tracing::warn!(%error, "Could not show the system tray hint"),
    }
}

pub(super) unsafe fn app_icon() -> windows::core::Result<HICON> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dot_is_in_a_corner_and_leaves_the_rest() {
        for side in [16, 20, 24, 32, 48] {
            let after = |x, y| {
                let mut pixel = [10, 200, 30, 255];
                add_dot(&mut pixel, x, y, side);
                pixel
            };
            let middle = side - (side as f32 * 0.27) as i32 - 1;
            let red = [DANGER.b(), DANGER.g(), DANGER.r(), 255];
            assert_eq!(after(middle, middle), red, "{side}");
            assert_eq!(after(side / 4, side / 4), [10, 200, 30, 255]);
            assert_eq!(after(side - 1, 0), [10, 200, 30, 255]);
        }
    }

    #[test]
    fn the_app_icon_takes_the_dot() {
        unsafe {
            let icon = with_red_dot(app_icon().unwrap()).unwrap();
            DestroyIcon(icon).unwrap();
        }
    }
}
