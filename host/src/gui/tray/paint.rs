//! Draw the small window with the palette, pictures and type of the host window.
use super::super::menu::Dot;
use super::{Button, Panel, PAD};
use crate::gui::{theme::*, ScreenMode};
use crate::i18n;
use eframe::egui::Color32;
use windows::core::HSTRING;
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::{Dwm::*, Gdi::*};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED};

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

/// Geist has no Chinese, Japanese or Korean. Windows fills in for one character
/// at a time, and by its own order: a Chinese word came out half in a Japanese
/// font. So such a text is written whole in the font Windows has for it.
pub(super) fn face(text: &str) -> &'static str {
    let any = |from: char, to: char| text.chars().any(|c| (from..=to).contains(&c));
    if any('\u{AC00}', '\u{D7AF}') {
        "Malgun Gothic"
    } else if any('\u{3040}', '\u{30FF}')
        || (i18n::active() == i18n::Lang::Ja && any('\u{2E80}', '\u{9FFF}'))
    {
        "Yu Gothic UI"
    } else if any('\u{2E80}', '\u{9FFF}') {
        "Microsoft YaHei UI"
    } else {
        "Geist"
    }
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
    width: f32,
    height: f32,
    rtl: bool,
}

// Text and line art are drawn at twice the output resolution. The memory
// DC owns no persistent objects, including while the tray is closed.
unsafe fn buffered(
    (dpi, rtl): (u32, bool),
    dest: HDC,
    width: i32,
    height: i32,
    draw: impl FnOnce(&Paint),
) {
    let dc = CreateCompatibleDC(dest);
    let bmp = CreateCompatibleBitmap(dest, width * 2, height * 2);
    if !dc.is_invalid() && !bmp.is_invalid() {
        let before = SelectObject(dc, bmp);
        let _ = SetBkMode(dc, TRANSPARENT);
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SelectObject(dc, GetStockObject(NULL_PEN));
        let scale = dpi as f32 / 48.0;
        let p = Paint {
            dc,
            scale,
            width: width as f32 * 2.0 / scale,
            height: height as f32 * 2.0 / scale,
            rtl,
        };
        p.fill([0.0, 0.0, p.width, p.height], CANVAS);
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
    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    fn rect(&self, [x, y, w, h]: [f32; 4]) -> RECT {
        let x = if self.rtl { self.width - x - w } else { x };
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + w),
            bottom: self.px(y + h),
        }
    }

    unsafe fn fill(&self, bounds: [f32; 4], c: Color32) {
        let _ = SetDCBrushColor(self.dc, color(c));
        FillRect(
            self.dc,
            &self.rect(bounds),
            HBRUSH(GetStockObject(DC_BRUSH).0),
        );
    }

    unsafe fn rounded(&self, bounds: [f32; 4], radius: f32, c: Color32) {
        let r = self.rect(bounds);
        let _ = SetDCBrushColor(self.dc, color(c));
        let d = self.px(radius * 2.0);
        let _ = RoundRect(self.dc, r.left, r.top, r.right + 1, r.bottom + 1, d, d);
    }

    /// A rounded `inside` with an edge `line` wide around it, all of it
    /// within `bounds`.
    unsafe fn edged(
        &self,
        [x, y, w, h]: [f32; 4],
        radius: f32,
        line: f32,
        edge: Color32,
        inside: Color32,
    ) {
        self.rounded([x, y, w, h], radius, edge);
        self.rounded(
            [x + line, y + line, w - 2.0 * line, h - 2.0 * line],
            radius - line,
            inside,
        );
    }

    unsafe fn line(&self, xy: &[(f32, f32)], c: Color32) {
        let points: Vec<_> = xy
            .iter()
            .map(|&(x, y)| POINT {
                x: self.px(x),
                y: self.px(y),
            })
            .collect();
        let pen = CreatePen(PS_SOLID, self.px(ART), color(c));
        let old = SelectObject(self.dc, pen);
        let _ = Polyline(self.dc, &points);
        SelectObject(self.dc, old);
        let _ = DeleteObject(pen);
    }

    unsafe fn font(&self, text: &str, size: f32, weight: i32) -> HFONT {
        self.font_named(face(text), size, weight)
    }

    unsafe fn font_named(&self, name: &str, size: f32, weight: i32) -> HFONT {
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
            &HSTRING::from(name),
        )
    }

    /// `DT_WORDBREAK` text starts at the top. A single line stands in the
    /// middle.
    unsafe fn text(
        &self,
        bounds: [f32; 4],
        value: &str,
        (size, weight): (f32, i32),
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
        if !flags.contains(DT_WORDBREAK) {
            align |= DT_VCENTER | DT_SINGLELINE;
        }
        let font = self.font(value, size, weight);
        let old = SelectObject(self.dc, font);
        let _ = SetTextColor(self.dc, color(c));
        DrawTextW(self.dc, &mut chars, &mut r, align);
        SelectObject(self.dc, old);
        let _ = DeleteObject(font);
    }

    unsafe fn text_width(&self, value: &str, (size, weight): (f32, i32)) -> f32 {
        let mut extent = SIZE::default();
        let font = self.font(value, size, weight);
        let old = SelectObject(self.dc, font);
        let _ = GetTextExtentPoint32W(
            self.dc,
            &value.encode_utf16().collect::<Vec<_>>(),
            &mut extent,
        );
        SelectObject(self.dc, old);
        let _ = DeleteObject(font);
        extent.cx as f32 / self.scale
    }

    /// How wide [`Self::text`] draws one line. Arabic is wider there than
    /// [`Self::text_width`] says.
    unsafe fn drawn_width(&self, value: &str, (size, weight): (f32, i32)) -> f32 {
        let mut r = RECT::default();
        let mut chars: Vec<u16> = value.encode_utf16().collect();
        let mut flags = DT_CALCRECT | DT_NOPREFIX | DT_SINGLELINE;
        if self.rtl {
            flags |= DT_RTLREADING;
        }
        let font = self.font(value, size, weight);
        let old = SelectObject(self.dc, font);
        DrawTextW(self.dc, &mut chars, &mut r, flags);
        SelectObject(self.dc, old);
        let _ = DeleteObject(font);
        (r.right - r.left) as f32 / self.scale
    }

    /// The home page's picture of `mode` (see `home::paint_mode`), 62 × 30.
    /// It is the same picture in a right-to-left language.
    unsafe fn mode(&self, mode: ScreenMode, x: f32, y: f32, ink: Color32, bg: Color32) {
        let x = if self.rtl { self.width - x - 62.0 } else { x };
        let p = Paint {
            rtl: false,
            ..*self
        };
        let half = ART / 2.0;
        for [left, top, w, h] in [[1.0, 1.0, 34.0, 22.0], [41.0, 7.0, 20.0, 16.0]] {
            let around = [x + left - half, y + top - half, w + ART, h + ART];
            p.edged(around, 3.0 + half, ART, ink, bg);
        }
        let line = |points: &[(f32, f32)]| {
            let points: Vec<_> = points.iter().map(|&(a, b)| (x + a, y + b)).collect();
            p.line(&points, ink);
        };
        line(&[(18.0, 23.5), (18.0, 28.0)]);
        line(&[(12.0, 28.5), (24.0, 28.5)]);
        match mode {
            ScreenMode::Second => {
                p.rounded([x + 6.0, y + 6.0, 14.0, 10.0], 1.5, ink);
                p.rounded([x + 46.0, y + 11.0, 10.0, 8.0], 1.5, mix(bg, ink, 55));
            }
            ScreenMode::Mirror => {
                p.rounded([x + 6.0, y + 6.0, 14.0, 10.0], 1.5, ink);
                p.rounded([x + 44.5, y + 10.0, 8.0, 6.5], 1.0, ink);
            }
            ScreenMode::Tablet => {
                line(&[
                    (7.0, 16.0),
                    (9.0, 12.2),
                    (11.0, 11.0),
                    (13.5, 13.2),
                    (16.0, 13.4),
                    (18.0, 11.0),
                    (20.0, 9.4),
                    (22.5, 11.0),
                    (25.0, 11.0),
                    (28.0, 9.0),
                ]);
                line(&[
                    (47.0, 19.0),
                    (48.0, 16.0),
                    (55.0, 9.0),
                    (57.0, 11.0),
                    (50.0, 18.0),
                    (47.0, 19.0),
                ]);
            }
        }
    }
}

/// How wide the lines of the pictures are.
const ART: f32 = 1.6;
const TITLE: (f32, i32) = (14.5, 600);
const SMALL_TEXT: (f32, i32) = (12.5, 400);

pub(super) unsafe fn contents(panel: &Panel, dc: HDC) {
    let view = panel.view.borrow().clone();
    let size = (panel.px(panel.width), panel.px(panel.height()));
    buffered((panel.dpi, panel.rtl), dc, size.0, size.1, |p| {
        let (w, h) = (p.width, p.height);
        p.fill([0.0, 0.0, w, h], BORDER_STRONG);
        p.fill([1.0, 1.0, w - 2.0, h - 2.0], CANVAS);
        let dot = match view.dot() {
            Dot::Good => ACCENT,
            Dot::Problem => WARNING,
            Dot::Quiet => TEXT_FAINT,
        };
        p.rounded([PAD, 22.0, 8.0, 8.0], 4.0, dot);
        let status = view.status();
        let status_width = p.text_width(status, SMALL_TEXT).ceil();
        let title_width = w - 2.0 * PAD - 17.0 - status_width - 10.0;
        p.text(
            [PAD + 17.0, PAD, title_width, 22.0],
            view.title(),
            TITLE,
            TEXT,
            DT_LEFT,
        );
        let color = if view.live() && view.dot() == Dot::Problem {
            WARNING
        } else {
            TEXT_MUTED
        };
        let x = w - PAD - status_width;
        p.text(
            [x, PAD, status_width, 22.0],
            status,
            SMALL_TEXT,
            color,
            DT_LEFT | DT_NOCLIP,
        );
        p.text(
            [PAD, 44.0, w - 2.0 * PAD, 36.0],
            view.note(),
            SMALL_TEXT,
            TEXT_MUTED,
            DT_LEFT | DT_WORDBREAK,
        );
        if view.camera.is_some() {
            let top = panel.camera_top();
            p.rounded([PAD, top + 5.0, 8.0, 8.0], 4.0, DANGER);
            p.text(
                [PAD + 17.0, top, w - 2.0 * PAD - 17.0, 18.0],
                &view.camera_line(),
                SMALL_TEXT,
                TEXT,
                DT_LEFT,
            );
        }
    });
}

/// How wide and high the closing sign is for its two lines.
pub(super) fn sign_size((dpi, rtl): (u32, bool), lines: [&str; 2]) -> (f32, f32) {
    let p = Paint {
        dc: unsafe { CreateCompatibleDC(None) },
        scale: dpi as f32 / 48.0,
        width: 0.0,
        height: 0.0,
        rtl,
    };
    let [title, line] = [(lines[0], TITLE), (lines[1], SMALL_TEXT)]
        .map(|(text, font)| unsafe { p.drawn_width(text, font).ceil() });
    let _ = unsafe { DeleteDC(p.dc) };
    (title.max(line) + 1.0 + 2.0 * SIGN_PAD, 86.0)
}

const SIGN_PAD: f32 = 20.0;

pub(super) unsafe fn sign(look: (u32, bool), dc: HDC, size: (i32, i32), lines: [&str; 2]) {
    buffered(look, dc, size.0, size.1, |p| {
        let (w, h) = (p.width, p.height);
        p.fill([0.0, 0.0, w, h], BORDER_STRONG);
        p.fill([1.0, 1.0, w - 2.0, h - 2.0], CANVAS);
        let inner = w - 2.0 * SIGN_PAD;
        p.text(
            [SIGN_PAD, 19.0, inner, 24.0],
            lines[0],
            TITLE,
            TEXT,
            DT_LEFT,
        );
        p.text(
            [SIGN_PAD, 45.0, inner, 22.0],
            lines[1],
            SMALL_TEXT,
            TEXT_MUTED,
            DT_LEFT,
        );
    });
}

pub(super) unsafe fn button(panel: &Panel, button: Button, item: &DRAWITEMSTRUCT) {
    let view = panel.view.borrow().clone();
    let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
    let hot = panel.hot.get() == item.hwndItem;
    let focus = item.itemState.0 & (ODS_FOCUS.0 | ODS_NOFOCUSRECT.0) == ODS_FOCUS.0;
    let caption = button.caption();
    let r = item.rcItem;
    let look = (panel.dpi, panel.rtl);
    buffered(look, item.hDC, r.right - r.left, r.bottom - r.top, |p| {
        let whole = [0.0, 0.0, p.width, p.height];
        let line = if focus { 2.0 } else { 1.0 };
        if let Some(mode) = button.mode() {
            let chosen = view.is_chosen(button);
            let (bg, edge, ink) = if chosen {
                (mix(SURFACE, ACCENT, 6), ACCENT, ACCENT)
            } else if hot {
                (SURFACE_RAISED, BORDER, TEXT_FAINT)
            } else {
                (SURFACE, BORDER, TEXT_FAINT)
            };
            p.edged(whole, 12.0, line, if focus { TEXT } else { edge }, bg);
            p.mode(mode, 10.0, 10.0, ink, bg);
            p.text(
                [10.0, 48.0, p.width - 14.0, 36.0],
                caption,
                (12.5, 600),
                TEXT,
                DT_LEFT | DT_WORDBREAK,
            );
            return;
        }
        let quiet = button == Button::Quit;
        let bg = match (quiet, pressed, hot) {
            (true, true, _) => SURFACE_HOVER,
            (true, false, true) => SURFACE_RAISED,
            (true, false, false) => CANVAS,
            (false, true, _) => mix(SURFACE_HOVER, TEXT, 4),
            (false, false, true) => SURFACE_HOVER,
            (false, false, false) => SURFACE_RAISED,
        };
        let edge = match quiet {
            _ if focus => TEXT,
            true => bg,
            false => BORDER_STRONG,
        };
        p.edged(whole, 9.0, line, edge, bg);
        let ink = if quiet && !hot { TEXT_MUTED } else { TEXT };
        let text = [6.0, 0.0, p.width - 12.0, p.height];
        p.text(text, caption, (13.0, 500), ink, DT_CENTER);
    });
}

/// The characters the font `text` is drawn in doesn't have, or None where
/// Windows lacks the font meant for it.
#[cfg(test)]
pub(super) fn missing(text: &str) -> Option<String> {
    unsafe {
        let paint = Paint {
            dc: CreateCompatibleDC(None),
            scale: 1.0,
            width: 0.0,
            height: 0.0,
            rtl: false,
        };
        let meant = paint.font_named(face(text), 14.0, 400);
        let old = SelectObject(paint.dc, meant);
        let mut name = [0; 64];
        let length = GetTextFaceW(paint.dc, Some(&mut name)) as usize;
        let name = String::from_utf16_lossy(&name[..length]);
        let installed = name.trim_end_matches('\0').eq_ignore_ascii_case(face(text));

        let drawn = paint.font(text, 14.0, 400);
        SelectObject(paint.dc, drawn);
        let has = |c: char| {
            let mut glyphs = [0; 2];
            let units: Vec<u16> = c.encode_utf16(&mut [0; 2]).to_vec();
            GetGlyphIndicesW(
                paint.dc,
                windows::core::PCWSTR(units.as_ptr()),
                units.len() as i32,
                glyphs.as_mut_ptr(),
                GGI_MARK_NONEXISTING_GLYPHS,
            );
            glyphs[0] != 0xFFFF
        };
        let missing = text.chars().filter(|&c| !has(c)).collect();
        SelectObject(paint.dc, old);
        for font in [meant, drawn] {
            let _ = DeleteObject(font);
        }
        let _ = DeleteDC(paint.dc);
        installed.then_some(missing)
    }
}
