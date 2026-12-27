//! A few words under the still picture, in the window's language. Windows
//! draws them with its own fonts.

use eternal_wire::camera::feed::Size;
use eternal_wire::camera::still::{self, BACKGROUND};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GdiFlush,
    SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX,
    DT_RTLREADING, DT_WORDBREAK, FW_SEMIBOLD, OUT_TT_PRECIS, TRANSPARENT,
};

use crate::i18n::Lang;

/// How light the words are, in BT.709 as the picture.
const INK: f32 = 210.0;

/// The still picture with these words, in NV12. Without them, should Windows
/// not draw them.
pub fn picture(size: Size, words: &str, lang: Lang) -> Vec<u8> {
    with_words(still::picture(size), size, words, lang)
}

/// `picture`, the still one, with the words on it.
fn with_words(mut picture: Vec<u8>, size: Size, words: &str, lang: Lang) -> Vec<u8> {
    // Below the drawing, in the part that is left of a picture cut to a square.
    let height = size.height as usize;
    let (width, lines) = (height * 9 / 10, height / 4);
    let (left, top) = ((size.width as usize - width) / 2, height * 72 / 100);
    if let Some(cover) = drawn(width, lines, height / 19, words, lang) {
        let rows = picture.chunks_exact_mut(size.width as usize).skip(top);
        for (row, cover) in rows.zip(cover.chunks_exact(width)) {
            for (dot, cover) in row[left..].iter_mut().zip(cover) {
                let share = f32::from(*cover) / 255.0;
                *dot = (BACKGROUND + (INK - BACKGROUND) * share).round() as u8;
            }
        }
    }
    picture
}

/// How much of each dot the words cover.
fn drawn(width: usize, height: usize, line: usize, words: &str, lang: Lang) -> Option<Vec<u8>> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // From the top down.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut order = DT_CENTER | DT_WORDBREAK | DT_NOPREFIX;
    if lang.is_rtl() {
        order |= DT_RTLREADING;
    }
    let mut words: Vec<u16> = words.encode_utf16().collect();
    let mut place = RECT {
        right: width as i32,
        bottom: height as i32,
        ..Default::default()
    };
    // SAFETY: objects of our own, put back and deleted after their use. The
    // bitmap has `width * height` dots of four bytes.
    unsafe {
        let mut dots = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut dots, None, 0).ok()?;
        let paper = CreateCompatibleDC(None);
        let font = CreateFontW(
            -(line as i32),
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0.into(),
            OUT_TT_PRECIS.0.into(),
            CLIP_DEFAULT_PRECIS.0.into(),
            ANTIALIASED_QUALITY.0.into(),
            DEFAULT_PITCH.0.into(),
            face(lang),
        );
        let (old_bitmap, old_font) = (SelectObject(paper, bitmap), SelectObject(paper, font));
        SetBkMode(paper, TRANSPARENT);
        SetTextColor(paper, COLORREF(0x00FF_FFFF));
        let is_drawn = DrawTextW(paper, &mut words, &mut place, order) > 0;
        let _ = GdiFlush();
        let cover = is_drawn.then(|| {
            let dots = std::slice::from_raw_parts(dots.cast::<[u8; 4]>(), width * height);
            dots.iter().map(|dot| dot[0]).collect()
        });
        SelectObject(paper, old_font);
        SelectObject(paper, old_bitmap);
        let _ = DeleteObject(font);
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(paper);
        cover
    }
}

/// Every Windows 11 has these.
fn face(lang: Lang) -> PCWSTR {
    match lang {
        Lang::ZhHans => w!("Microsoft YaHei UI"),
        Lang::Ja => w!("Yu Gothic UI"),
        Lang::Ko => w!("Malgun Gothic"),
        Lang::Hi => w!("Nirmala UI"),
        _ => w!("Segoe UI"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use eternal_wire::camera::feed::SIZES;

    use super::*;
    use crate::camera::{ASKING, NOBODY_THERE, OFF, OTHER_ASKS, OTHER_STAYS, SWITCHED_OFF};
    use crate::i18n::{about_device, text_in, Device};

    const ALL: [&str; 6] = [
        NOBODY_THERE,
        ASKING,
        OFF,
        SWITCHED_OFF,
        OTHER_ASKS,
        OTHER_STAYS,
    ];

    #[test]
    fn the_words_have_room_in_every_language() {
        for size in SIZES {
            let still = still::picture(size);
            let (width, height) = (size.width as usize, size.height as usize);
            for lang in Lang::ALL {
                let each = |words| {
                    [Device::Ipad, Device::Iphone, Device::Either].map(|device| (words, device))
                };
                let said = ALL.into_iter().flat_map(each);
                let said =
                    said.map(|(words, device)| about_device(device, || text_in(lang, words, &[])));
                // Most are the same words about every device.
                for words in said.collect::<BTreeSet<_>>() {
                    let picture = with_words(still.clone(), size, &words, lang);
                    // Whether any dot from `left` up to `right` changed in a row.
                    let differs = |row: usize, left: usize, right: usize| {
                        let dots = row * width + left..row * width + right;
                        picture[dots.clone()] != still[dots]
                    };
                    let rows = picture.len() / width;
                    let inked: Vec<_> = (0..rows).filter(|row| differs(*row, 0, width)).collect();
                    let (first, last) = (inked[0], inked[inked.len() - 1]);
                    // Two lines at most, and none is cut off.
                    let what = format!("{lang:?}, {height}: {words}");
                    assert!(first >= height * 72 / 100, "{what}");
                    assert!(last < height * 87 / 100, "{what}: down to {last}");
                    let square = (width - height) / 2;
                    let aside = |row: &usize| {
                        differs(*row, 0, square) || differs(*row, width - square, width)
                    };
                    assert!(!inked.iter().any(aside), "{what}");
                }
            }
        }
    }
}
