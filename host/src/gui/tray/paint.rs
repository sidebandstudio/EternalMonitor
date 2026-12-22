//! Draw the popup with the same palette, icon and type as the host window.
use super::{Button, Panel, HEIGHT};
use crate::gui::{theme::*, update_toast::imp::app_icon, StreamState};
use eframe::egui::Color32;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::{Dwm::*, Gdi::*};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED};
use windows::Win32::UI::WindowsAndMessaging::{DrawIconEx, DI_NORMAL};

pub(super) fn load_fonts() -> Vec<HANDLE> {
    let mut fonts = Vec::new();
    for data in [
        include_bytes!("../../../assets/fonts/Geist-Regular.ttf").as_slice(),
        include_bytes!("../../../assets/fonts/Geist-Medium.ttf").as_slice(),
        include_bytes!("../../../assets/fonts/Geist-SemiBold.ttf").as_slice(),
    ] {
        // The binding types this output parameter as const.
        let mut count = 0;
        let handle = unsafe {
            AddFontMemResourceEx(
                data.as_ptr().cast(),
                data.len() as u32,
                None,
                &raw mut count,
            )
        };
        if !handle.is_invalid() {
            fonts.push(handle);
        }
    }
    fonts
}

fn color(value: Color32) -> COLORREF {
    COLORREF(u32::from_le_bytes([value.r(), value.g(), value.b(), 0]))
}

pub(super) unsafe fn frame(hwnd: HWND) {
    for (key, value) in [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, 1u32),
        (DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0 as u32),
        (DWMWA_BORDER_COLOR, color(BORDER_STRONG).0),
    ] {
        let _ = DwmSetWindowAttribute(
            hwnd,
            key,
            (&value as *const u32).cast(),
            size_of::<u32>() as u32,
        );
    }
}

struct Paint {
    dc: HDC,
    scale: f32,
    width: i32,
    rtl: bool,
}

// Text and line art are drawn at twice the output resolution. The memory
// DC owns no persistent objects, including while the tray is closed.
unsafe fn buffered(panel: &Panel, dest: HDC, width: i32, height: i32, draw: impl FnOnce(&Paint)) {
    let dc = CreateCompatibleDC(dest);
    let bmp = CreateCompatibleBitmap(dest, width * 2, height * 2);
    if !dc.is_invalid() && !bmp.is_invalid() {
        let before = SelectObject(dc, bmp);
        let _ = SetBkMode(dc, TRANSPARENT);
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SelectObject(dc, GetStockObject(NULL_PEN));
        let scale = panel.dpi as f32 / 48.0;
        let p = Paint {
            dc,
            scale,
            width: (width as f32 * 2.0 / scale).round() as i32,
            rtl: panel.rtl,
        };
        p.fill([-1, 0, p.width + 2, height + 1], SURFACE);
        draw(&p);
        let saved = SaveDC(dest);
        SetStretchBltMode(dest, HALFTONE);
        let _ = SetBrushOrgEx(dest, 0, 0, None);
        let _ = StretchBlt(
            dest,
            0,
            0,
            width,
            height,
            dc,
            0,
            0,
            width * 2,
            height * 2,
            SRCCOPY,
        );
        let _ = RestoreDC(dest, saved);
        SelectObject(dc, before);
    }
    let _ = DeleteObject(bmp);
    let _ = DeleteDC(dc);
}

impl Paint {
    fn px(&self, v: i32) -> i32 {
        (v as f32 * self.scale).round() as i32
    }

    fn rect(&self, [x, y, w, h]: [i32; 4]) -> RECT {
        let x = if self.rtl { self.width - x - w } else { x };
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + w),
            bottom: self.px(y + h),
        }
    }

    fn point(&self, x: i32, y: i32) -> POINT {
        POINT {
            x: self.px(if self.rtl { self.width - x } else { x }),
            y: self.px(y),
        }
    }

    unsafe fn fill(&self, bounds: [i32; 4], c: Color32) {
        let _ = SetDCBrushColor(self.dc, color(c));
        FillRect(
            self.dc,
            &self.rect(bounds),
            HBRUSH(GetStockObject(DC_BRUSH).0),
        );
    }

    unsafe fn rounded(&self, bounds: [i32; 4], radius: i32, c: Color32) {
        let r = self.rect(bounds);
        let _ = SetDCBrushColor(self.dc, color(c));
        let d = self.px(radius * 2);
        let _ = RoundRect(self.dc, r.left, r.top, r.right + 1, r.bottom + 1, d, d);
    }

    unsafe fn shape(&self, xy: &[(i32, i32)], c: Color32) {
        let points: Vec<_> = xy.iter().map(|(x, y)| self.point(*x, *y)).collect();
        let _ = SetDCBrushColor(self.dc, color(c));
        let _ = Polygon(self.dc, &points);
    }

    unsafe fn line(&self, xy: &[(i32, i32)], c: Color32) {
        let points: Vec<_> = xy.iter().map(|(x, y)| self.point(*x, *y)).collect();
        let pen = CreatePen(PS_SOLID, (self.scale * 1.55).round() as i32, color(c));
        let old = SelectObject(self.dc, pen);
        let _ = Polyline(self.dc, &points);
        SelectObject(self.dc, old);
        let _ = DeleteObject(pen);
    }

    unsafe fn font(&self, size: i32, weight: i32) -> HFONT {
        CreateFontW(
            -self.px(size),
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
            ANTIALIASED_QUALITY.0 as u32,
            DEFAULT_PITCH.0 as u32,
            w!("Geist"),
        )
    }

    unsafe fn text(
        &self,
        bounds: [i32; 4],
        value: &str,
        size: i32,
        weight: i32,
        c: Color32,
        flags: DRAW_TEXT_FORMAT,
    ) {
        // Empty Rust slices have a dangling pointer. Windows may still
        // inspect the first character even when the length is zero.
        if value.is_empty() {
            return;
        }
        let mut r = self.rect(bounds);
        let mut chars: Vec<u16> = value.encode_utf16().collect();
        let mut align = flags | DT_NOPREFIX | DT_END_ELLIPSIS;
        if self.rtl {
            align |= DT_RTLREADING;
            if !flags.contains(DT_CENTER) {
                align |= DT_RIGHT;
            }
        }
        let font = self.font(size, weight);
        let old = SelectObject(self.dc, font);
        let _ = SetTextColor(self.dc, color(c));
        if flags.contains(DT_WORDBREAK) {
            let mut required = r;
            let h = DrawTextW(self.dc, &mut chars, &mut required, align | DT_CALCRECT);
            r.top += ((r.bottom - r.top - h) / 2).max(0);
        } else {
            align |= DT_VCENTER | DT_SINGLELINE;
        }
        DrawTextW(self.dc, &mut chars, &mut r, align);
        SelectObject(self.dc, old);
        let _ = DeleteObject(font);
    }

    unsafe fn label_width(&self, value: &str) -> i32 {
        let mut size = SIZE::default();
        let font = self.font(13, 500);
        let old = SelectObject(self.dc, font);
        let _ = GetTextExtentPoint32W(
            self.dc,
            &value.encode_utf16().collect::<Vec<_>>(),
            &mut size,
        );
        SelectObject(self.dc, old);
        let _ = DeleteObject(font);
        (size.cx as f32 / self.scale).ceil() as i32
    }
}

pub(super) unsafe fn contents(panel: &Panel, dc: HDC) {
    let view = panel.view.borrow().clone();
    buffered(panel, dc, panel.px(panel.width), panel.px(HEIGHT), |p| {
        let w = p.width;
        p.fill([0, 0, w, HEIGHT], BORDER_STRONG);
        p.fill([1, 1, w - 2, HEIGHT - 2], SURFACE);
        p.fill([1, 51, w - 2, 1], BORDER);
        p.fill([1, 274, w - 2, 1], BORDER);
        if let Ok(icon) = app_icon() {
            let r = p.rect([15, 13, 25, 25]);
            let _ = DrawIconEx(
                p.dc,
                r.left,
                r.top,
                icon,
                p.px(25),
                p.px(25),
                0,
                None,
                DI_NORMAL,
            );
        }
        p.text(
            [47, 8, w - 155, 35],
            "EternalMonitor",
            14,
            600,
            TEXT,
            DT_LEFT,
        );
        let tone = match view.state {
            StreamState::Streaming | StreamState::Ready => ACCENT,
            StreamState::Off | StreamState::ShuttingDown => TEXT_MUTED,
            _ => WARNING,
        };
        for (r, tint) in [(16, 22), (15, 9), (9, 24), (5, 100)] {
            p.rounded([32 - r, 90 - r, 2 * r, 2 * r], r, mix(SURFACE, tone, tint));
        }
        if view.state == StreamState::Ready {
            p.rounded([29, 87, 6, 6], 3, SURFACE);
        }
        let detail = view.detail();
        p.text(
            [59, if detail.is_empty() { 77 } else { 67 }, w - 171, 25],
            view.title(),
            17,
            600,
            TEXT,
            DT_LEFT,
        );
        p.text([59, 92, w - 171, 20], &detail, 12, 400, TEXT_MUTED, DT_LEFT);
        p.text(
            [13, 228, w - 26, 40],
            &view.hint(),
            12,
            400,
            if view.mirroring_instead() {
                WARNING
            } else {
                TEXT_MUTED
            },
            DT_CENTER | DT_WORDBREAK,
        );
    });
}

impl Paint {
    // The two landscapes match in mirror mode and continue across the
    // desktop in extended mode. Selection is also marked by a check.
    unsafe fn displays(&self, extend: bool, ink: Color32, bg: Color32) {
        let x = (self.width - 90) / 2;
        self.rounded([x, 19, 54, 33], 4, ink);
        self.rounded([x + 2, 21, 50, 29], 2, CANVAS);
        self.fill([x + 26, 52, 2, 5], ink);
        self.rounded([x + 17, 57, 20, 2], 1, ink);
        self.rounded([x + 57, 27, 34, 25], 4, ink);
        self.rounded([x + 59, 29, 30, 21], 2, CANVAS);
        self.fill([x + 71, 48, 6, 1], mix(bg, ink, 60));
        let light = mix(bg, ink, 70);
        let dim = mix(bg, ink, 28);
        self.rounded([x + 10, 26, 6, 6], 3, ink);
        self.shape(
            &[
                (x + 4, 42),
                (x + 19, 33),
                (x + 32, 40),
                (x + 43, 32),
                (x + 50, 37),
                (x + 50, 48),
                (x + 4, 48),
            ],
            dim,
        );
        self.shape(
            &[
                (x + 4, 47),
                (x + 14, 40),
                (x + 23, 43),
                (x + 35, 34),
                (x + 50, 43),
                (x + 50, 48),
                (x + 4, 48),
            ],
            light,
        );
        if extend {
            self.shape(
                &[
                    (x + 61, 36),
                    (x + 72, 42),
                    (x + 81, 35),
                    (x + 87, 39),
                    (x + 87, 46),
                    (x + 61, 46),
                ],
                dim,
            );
            self.shape(
                &[
                    (x + 61, 42),
                    (x + 68, 44),
                    (x + 80, 39),
                    (x + 87, 42),
                    (x + 87, 46),
                    (x + 61, 46),
                ],
                light,
            );
        } else {
            self.rounded([x + 64, 32, 4, 4], 2, ink);
            self.shape(
                &[
                    (x + 61, 42),
                    (x + 69, 37),
                    (x + 77, 41),
                    (x + 83, 36),
                    (x + 87, 39),
                    (x + 87, 46),
                    (x + 61, 46),
                ],
                dim,
            );
            self.shape(
                &[
                    (x + 61, 45),
                    (x + 67, 41),
                    (x + 72, 43),
                    (x + 79, 38),
                    (x + 87, 43),
                    (x + 87, 46),
                    (x + 61, 46),
                ],
                light,
            );
        }
    }
}

pub(super) unsafe fn button(panel: &Panel, button: Button, item: &DRAWITEMSTRUCT) {
    let view = panel.view.borrow().clone();
    let enabled = view.action(button).is_some();
    let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
    let hot = enabled && panel.hot.get() == item.hwndItem;
    let focus = item.itemState.0 & ODS_FOCUS.0 != 0;
    let caption = view.caption(button);
    let rect = item.rcItem;
    buffered(
        panel,
        item.hDC,
        rect.right - rect.left,
        rect.bottom - rect.top,
        |p| {
            let w = p.width;
            let mut ink = if !enabled {
                TEXT_FAINT
            } else if hot || focus {
                TEXT
            } else {
                TEXT_MUTED
            };
            let pad = if pressed { 2 } else { 1 };
            match button {
                Button::Mirror | Button::Extend => {
                    let extend = button == Button::Extend;
                    let active = !view.tablet && button == view.checked_mode();
                    let fallback = extend && view.mirroring_instead();
                    let (rim, bg) = if active {
                        ink = ACCENT;
                        (
                            mix(SURFACE, ACCENT, if hot { 85 } else { 48 }),
                            mix(SURFACE, ACCENT, if hot { 13 } else { 7 }),
                        )
                    } else if fallback {
                        ink = WARNING;
                        (
                            tint_border(ink),
                            mix(SURFACE, ink, if hot { 14 } else { 5 }),
                        )
                    } else if hot {
                        ink = mix(TEXT, ACCENT, 35);
                        (mix(SURFACE, ACCENT, 30), SURFACE_HOVER)
                    } else {
                        ink = TEXT;
                        (BORDER_STRONG, SURFACE_RAISED)
                    };
                    p.rounded([0, 0, w, 94], 10, if focus { TEXT } else { rim });
                    let d = if focus { 2 } else { pad };
                    p.rounded([d, d, w - d * 2, 94 - d * 2], 10 - d, bg);
                    if active {
                        p.rounded([w - 21, 7, 14, 14], 7, ACCENT);
                        let x = w - 14;
                        let dir = if p.rtl { -1 } else { 1 };
                        p.line(
                            &[(x - 3 * dir, 14), (x - dir, 16), (x + 3 * dir, 12)],
                            ON_ACCENT,
                        );
                    } else if fallback {
                        p.rounded([w - 21, 7, 14, 14], 7, WARNING);
                        p.rounded([w - 15, 10, 2, 5], 1, CANVAS);
                        p.rounded([w - 15, 16, 2, 2], 1, CANVAS);
                    }
                    p.displays(extend, ink, bg);
                    p.text(
                        [6, 60, w - 12, 30],
                        caption,
                        13,
                        600,
                        ink,
                        DT_CENTER | DT_WORDBREAK,
                    );
                }
                Button::Power => {
                    let start = view.state == StreamState::Off;
                    if enabled {
                        ink = if start { ACCENT } else { DANGER };
                    }
                    let rim = if focus {
                        TEXT
                    } else {
                        mix(SURFACE, ink, if hot { 55 } else { 30 })
                    };
                    let bg = mix(
                        SURFACE,
                        ink,
                        if pressed {
                            26
                        } else if hot {
                            17
                        } else {
                            9
                        },
                    );
                    p.rounded([0, 0, w, 35], 8, rim);
                    p.rounded([pad, pad, w - pad * 2, 35 - pad * 2], 8 - pad, bg);
                    let x = ((w - p.label_width(caption) - 17) / 2).max(6);
                    if start {
                        p.shape(&[(x, 12), (x + 10, 18), (x, 24)], ink);
                    } else {
                        p.rounded([x, 13, 9, 9], 2, ink);
                    }
                    p.text([x + 17, 0, w - x - 21, 35], caption, 13, 500, ink, DT_LEFT);
                }
                Button::Open | Button::Restart | Button::Quit => {
                    if hot || focus {
                        p.rounded(
                            [0, 0, w, 34],
                            7,
                            if focus { TEXT_MUTED } else { SURFACE_HOVER },
                        );
                        p.rounded(
                            [pad, pad, w - 2 * pad, 34 - 2 * pad],
                            6,
                            if pressed {
                                BORDER_STRONG
                            } else {
                                SURFACE_HOVER
                            },
                        );
                    }
                    let x = (w - p.label_width(caption) - 29).max(8);
                    match button {
                        Button::Open => {
                            p.line(&[(w - 19, 13), (w - 12, 13), (w - 12, 20)], ink);
                            p.line(&[(w - 19, 20), (w - 12, 13)], ink);
                            p.text([x, 0, w - x - 24, 34], caption, 13, 500, ink, DT_LEFT);
                        }
                        Button::Restart => {
                            p.line(
                                &[
                                    (23, 16),
                                    (22, 20),
                                    (20, 22),
                                    (17, 23),
                                    (13, 22),
                                    (11, 20),
                                    (10, 17),
                                    (11, 14),
                                    (13, 12),
                                    (16, 11),
                                    (19, 11),
                                    (22, 13),
                                ],
                                ink,
                            );
                            p.line(&[(18, 14), (22, 14), (22, 10)], ink);
                            p.text([32, 0, w - 36, 34], caption, 13, 500, ink, DT_LEFT);
                        }
                        Button::Quit => {
                            p.line(
                                &[
                                    (x + 3, 12),
                                    (x + 1, 14),
                                    (x, 17),
                                    (x + 1, 20),
                                    (x + 3, 22),
                                    (x + 6, 23),
                                    (x + 9, 22),
                                    (x + 11, 20),
                                    (x + 12, 17),
                                    (x + 11, 14),
                                    (x + 9, 12),
                                ],
                                ink,
                            );
                            p.line(&[(x + 6, 10), (x + 6, 16)], ink);
                            p.text([x + 20, 0, w - x - 24, 34], caption, 13, 500, ink, DT_LEFT);
                        }
                        _ => unreachable!(),
                    }
                }
            }
        },
    );
}
