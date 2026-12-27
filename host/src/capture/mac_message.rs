//! What the device shows while macOS won't let EternalMonitor see the
//! screen: a still picture with one sentence saying what to do on the Mac,
//! in the language the Mac's window speaks. It goes out as video, so every
//! version of the iPad app shows it.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use objc2_core_foundation::{
    CFAttributedString, CFDictionary, CFMutableAttributedString, CFRange, CFRetained, CFString,
    CFType, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColor, CGColorSpace, CGContext, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGPath,
};
use objc2_core_text::{
    kCTFontAttributeName, kCTForegroundColorAttributeName, kCTParagraphStyleAttributeName, CTFont,
    CTFontUIFontType, CTFramesetter, CTParagraphStyle, CTParagraphStyleSetting,
    CTParagraphStyleSpecifier, CTTextAlignment,
};
use tracing::{info, warn};

use super::{heartbeat, idle_heartbeat, keepalive_due, FrameSlot, RawFrame};
use crate::i18n;
use crate::supervisor::Publisher;

pub(crate) const TITLE: &str = "Your Mac can't share its screen yet";
pub(crate) const BODY: &str =
    "On your Mac, open EternalMonitor and click Open System Settings. The picture appears here when Screen Recording is on.";

/// Before a client says how large its screen is.
const DEFAULT_SIZE: (u32, u32) = (1920, 1080);
/// How often the loop looks for a stop, a client and the permission.
const POLL: Duration = Duration::from_millis(50);

/// Streams the sentence until `done`, or until the stream stops. Returns
/// whether it stopped. `size` is the picture the client's screen wants.
pub(super) fn run(
    slot: &FrameSlot,
    publisher: Publisher,
    frame_number: &mut u64,
    size: impl Fn() -> Option<(u32, u32)>,
    mut done: impl FnMut() -> bool,
) -> bool {
    let shared = publisher.shared;
    info!("Showing what to do about Screen Recording instead of the screen");
    struct Picture {
        pixels: Arc<Vec<u8>>,
        size: (u32, u32),
    }
    // The picture on screen, and when it was sent.
    let mut shown: Option<Picture> = None;
    let mut sent = Instant::now();
    loop {
        if super::stopping(shared, publisher.generation) {
            return true;
        }
        if done() {
            return false;
        }
        heartbeat(&shared.hb_capture_loop_ms);
        if !shared.client_connected() {
            idle_heartbeat(shared, crate::clock::host_now_us() / 1000);
            shown = None;
            std::thread::sleep(POLL);
            continue;
        }
        let now = Instant::now();
        let size = size().unwrap_or(DEFAULT_SIZE);
        let fresh = shown.as_ref().is_none_or(|picture| picture.size != size);
        if !fresh
            && !keepalive_due(
                now - sent,
                shared.force_next_idr.load(Ordering::SeqCst),
                true,
            )
        {
            std::thread::sleep(POLL);
            continue;
        }
        if fresh {
            let lang = i18n::resolve(crate::settings::SettingsFile::load().language.as_deref());
            let pixels = draw(size, i18n::text(lang, TITLE), i18n::text(lang, BODY));
            shown = Some(Picture {
                pixels: Arc::new(pixels),
                size,
            });
        }
        let picture = shown.as_ref().expect("drawn above");
        let (width, height) = picture.size;
        if !super::note_frame(publisher, (width, height)) {
            // The stream is over; the next look at it above ends this.
            std::thread::sleep(POLL);
            continue;
        }
        *frame_number += 1;
        slot.publish(RawFrame {
            frame_number: *frame_number,
            timestamp: now,
            data: Arc::clone(&picture.pixels),
            width,
            height,
            cached: !fresh,
            surface: None,
        });
        sent = now;
    }
}

/// Light text on near-black, centred, as BGRA. Large enough to read from
/// where a second screen stands, and wrapped to the width it has.
fn draw((width, height): (u32, u32), title: &str, body: &str) -> Vec<u8> {
    let stride = width as usize * 4;
    let mut pixels = vec![0u8; stride * height as usize];
    let space = CGColorSpace::new_device_rgb();
    // SAFETY: `pixels` holds `height` rows of `stride` bytes and outlives
    // the context, which is dropped before it is returned.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            width as usize,
            height as usize,
            8,
            stride,
            space.as_deref(),
            CGImageAlphaInfo::NoneSkipFirst.0 | CGImageByteOrderInfo::Order32Little.0,
        )
    };
    let Some(context) = context else {
        warn!(width, height, "Could not draw the Screen Recording message");
        return pixels;
    };
    let (w, h) = (f64::from(width), f64::from(height));
    CGContext::set_rgb_fill_color(Some(&context), 0.055, 0.06, 0.075, 1.0);
    CGContext::fill_rect(Some(&context), rect(0.0, 0.0, w, h));

    let unit = w.min(h) / 100.0;
    let text = CFMutableAttributedString::new(None, 0).expect("an empty string");
    append(&text, &format!("{title}\n"), unit * 6.0, true, 0.96);
    append(&text, body, unit * 4.0, false, 0.74);
    let column = w * 0.8;
    // SAFETY: valid objects; a null range end means the whole text, and no
    // out-pointer is asked for.
    unsafe {
        let setter = CTFramesetter::with_attributed_string(&text);
        let all = CFRange {
            location: 0,
            length: 0,
        };
        let fits = setter.suggest_frame_size_with_constraints(
            all,
            None,
            CGSize {
                width: column,
                height: h,
            },
            std::ptr::null_mut(),
        );
        let block = fits.height.ceil().min(h);
        let area = rect((w - column) / 2.0, (h - block) / 2.0, column, block);
        let path = CGPath::with_rect(area, std::ptr::null());
        setter.frame(all, &path, None).draw(&context);
    }
    CGContext::flush(Some(&context));
    drop(context);
    pixels
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect {
        origin: CGPoint { x, y },
        size: CGSize { width, height },
    }
}

fn append(text: &CFMutableAttributedString, words: &str, points: f64, bold: bool, brightness: f64) {
    let kind = if bold {
        CTFontUIFontType::EmphasizedSystem
    } else {
        CTFontUIFontType::System
    };
    let alignment = CTTextAlignment::Center;
    let spacing = points * 0.45;
    let settings = [
        CTParagraphStyleSetting {
            spec: CTParagraphStyleSpecifier::Alignment,
            valueSize: std::mem::size_of_val(&alignment),
            value: NonNull::from(&alignment).cast(),
        },
        CTParagraphStyleSetting {
            spec: CTParagraphStyleSpecifier::ParagraphSpacing,
            valueSize: std::mem::size_of_val(&spacing),
            value: NonNull::from(&spacing).cast(),
        },
    ];
    // SAFETY: CoreText copies the settings, and each attribute gets the type
    // its name asks for.
    unsafe {
        let Some(font) = CTFont::new_ui_font_for_language(kind, points, None) else {
            return;
        };
        let style = CTParagraphStyle::new(settings.as_ptr(), settings.len());
        let color = CGColor::new_generic_rgb(brightness, brightness, brightness, 1.0);
        let values: [&CFType; 3] = [font.as_ref(), color.as_ref(), style.as_ref()];
        let names = [
            kCTFontAttributeName,
            kCTForegroundColorAttributeName,
            kCTParagraphStyleAttributeName,
        ];
        let attributes: CFRetained<CFDictionary<CFString, CFType>> =
            CFDictionary::from_slices(&names, &values);
        let piece = CFAttributedString::new(
            None,
            Some(&CFString::from_str(words)),
            Some(attributes.as_opaque()),
        );
        let end = CFRange {
            location: text.length(),
            length: 0,
        };
        CFMutableAttributedString::replace_attributed_string(Some(text), end, piece.as_deref());
    }
}

#[cfg(test)]
mod tests {
    use super::super::Taken;
    use super::*;
    use crate::control::SharedControl;
    use crate::i18n::Lang;

    fn lit(picture: &[u8]) -> usize {
        picture
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[1] > 120)
            .count()
    }

    /// The rows and columns the text covers, as fractions of the picture.
    fn extent(picture: &[u8], (width, height): (u32, u32)) -> (f64, f64, f64, f64) {
        let (mut left, mut right, mut top, mut bottom) = (width, 0, height, 0);
        for (i, pixel) in picture.as_chunks::<4>().0.iter().enumerate() {
            if pixel[1] > 120 {
                let (x, y) = (i as u32 % width, i as u32 / width);
                (left, right) = (left.min(x), right.max(x));
                (top, bottom) = (top.min(y), bottom.max(y));
            }
        }
        let (w, h) = (f64::from(width), f64::from(height));
        (
            f64::from(left) / w,
            f64::from(right) / w,
            f64::from(top) / h,
            f64::from(bottom) / h,
        )
    }

    #[test]
    fn the_sentence_fits_every_screen_in_every_language() {
        for size in [(2752, 2064), (2670, 1878), (1398, 2034), (640, 480)] {
            for lang in Lang::ALL {
                let picture = draw(size, i18n::text(lang, TITLE), i18n::text(lang, BODY));
                assert_eq!(picture.len(), (size.0 * size.1 * 4) as usize);
                assert!(lit(&picture) > 200, "{lang:?} at {size:?} drew nothing");
                let (left, right, top, bottom) = extent(&picture, size);
                assert!(
                    left > 0.09 && right < 0.91 && top > 0.1 && bottom < 0.9,
                    "{lang:?} at {size:?}: {left} {right} {top} {bottom}"
                );
            }
        }
    }

    #[test]
    fn it_is_sent_once_and_then_kept_alive_until_the_permission_is_there() {
        let shared = SharedControl::new(0, 1_000_000);
        let publisher = Publisher::live(&shared);
        crate::capture::mac_screen::tests::connect(&shared, 1, (640, 480));
        let (slot, frames) = super::super::frame_slot();
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut frame_number = 40;
        let mut sent = Vec::new();
        let stopped = run(
            &slot,
            publisher,
            &mut frame_number,
            || Some((640, 480)),
            || {
                assert!(Instant::now() < deadline, "not kept alive");
                if let Taken::Frame(frame) = frames.take_within(Duration::ZERO, &mut None) {
                    sent.push(frame);
                }
                sent.len() == 3
            },
        );
        assert!(!stopped, "the permission ended it");
        // One new picture and two keepalives, numbered on from before.
        let each: Vec<_> = sent.iter().map(|f| (f.frame_number, f.cached)).collect();
        assert_eq!(each, [(41, false), (42, true), (43, true)]);
        assert!(sent
            .iter()
            .all(|frame| frame.surface.is_none() && (frame.width, frame.height) == (640, 480)));

        shared.running.store(false, Ordering::SeqCst);
        assert!(run(&slot, publisher, &mut frame_number, || None, || false));
    }
}
