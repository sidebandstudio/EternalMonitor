//! A portal prompt can outlive the viewer's first-picture timeout. Send
//! instructions as video so already-installed clients can wait, too.
//! These pixels have no input target. They never contain desktop content.
use super::{frame_buffer, FrameSlot, Publisher, RawFrame};
use eframe::egui::{Color32, FontFamily, FontId};
use std::{
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

const WIDTH: usize = 1280;
const HEIGHT: usize = 720;
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Notice {
    Approve,
    SelectNewOutput,
    Stopped,
}

impl Notice {
    fn draw(self) -> Vec<u8> {
        let mut data = frame_buffer(WIDTH * HEIGHT * 4);
        for pixel in data[..WIDTH * HEIGHT * 4].as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&[19, 16, 14, 255]);
        }
        use crate::i18n::tr;
        let (title, body, more) = match self {
            Self::Approve => (
                tr("Allow screen sharing on your computer"),
                tr("Approve the request on your Linux desktop."),
                tr("Your screen will appear here."),
            ),
            Self::SelectNewOutput => (
                tr("Set up your second screen"),
                tr("If KDE asks which screen to share, choose New Virtual Output."),
                tr("Approve the request on your computer."),
            ),
            Self::Stopped => (
                tr("Screen sharing stopped"),
                tr("Check EternalMonitor on your computer for details."),
                tr("Try again there or reconnect this device."),
            ),
        };
        let (mut fonts, bold) = crate::gui::fonts::notice_fonts();
        let lines = [
            ("EternalMonitor", bold.clone(), 31., 244, [105, 247, 213]),
            (title, bold, 49., 320, [251, 249, 247]),
            (body, FontFamily::Proportional, 32., 400, [211, 201, 195]),
            (more, FontFamily::Proportional, 32., 453, [211, 201, 195]),
        ];
        let lines = lines.map(|(text, family, height, y, bgr)| {
            let mut view = fonts.with_pixels_per_point(1.);
            let mut layout = |size| {
                view.layout_no_wrap(
                    text.to_owned(),
                    FontId::new(size, family.clone()),
                    Color32::WHITE,
                )
            };
            let mut line = layout(height);
            let ratio = (WIDTH as f32 * 0.86) / line.size().x;
            if ratio < 1. {
                line = layout((height * ratio).floor());
            }
            (line, y, bgr)
        });
        // One texel per pixel. Glyph offsets already include the shaping
        // engine's positions for joins, combining marks and mixed scripts.
        let atlas = fonts.image();
        for (line, center, bgr) in lines {
            let x = (WIDTH as f32 - line.size().x) * 0.5;
            let y = center as f32 - line.size().y * 0.5;
            for row in &line.rows {
                for glyph in &row.glyphs {
                    let uv = glyph.uv_rect;
                    let origin = glyph.pos + uv.offset + row.pos.to_vec2();
                    let left = (x + origin.x).round() as i32;
                    let top = (y + origin.y).round() as i32;
                    for v in uv.min[1]..uv.max[1] {
                        let py = top + i32::from(v - uv.min[1]);
                        if !(0..HEIGHT as i32).contains(&py) {
                            continue;
                        }
                        for u in uv.min[0]..uv.max[0] {
                            let px = left + i32::from(u - uv.min[0]);
                            if !(0..WIDTH as i32).contains(&px) {
                                continue;
                            }
                            let alpha = u32::from(atlas[(u as usize, v as usize)].a());
                            let offset = (py as usize * WIDTH + px as usize) * 4;
                            for (dst, src) in data[offset..offset + 3].iter_mut().zip(bgr) {
                                *dst = ((u32::from(*dst) * (255 - alpha) + src * alpha + 127) / 255)
                                    as u8;
                            }
                        }
                    }
                }
            }
        }
        data
    }
}

pub(super) struct Waiting {
    kind: Option<Notice>,
    sent: Instant,
    picture: Arc<Vec<u8>>,
}

impl Waiting {
    pub fn new() -> Self {
        Self {
            kind: None,
            sent: Instant::now(),
            picture: Arc::default(),
        }
    }
    pub fn tick(
        &mut self,
        kind: Notice,
        slot: &FrameSlot,
        publisher: Publisher<'_>,
        number: &mut u64,
    ) {
        let fresh = self.kind != Some(kind);
        if fresh {
            // No flash for a picker that returns immediately.
            if self.kind.is_none() && self.sent.elapsed() < Duration::from_millis(400) {
                return;
            }
            self.kind = Some(kind);
            if let Some(host) = &publisher.shared.linux {
                use eternal_wire::v2::control::{NOTICE_LINUX_APPROVAL, NOTICE_LINUX_STOPPED};
                host.notice.store(
                    if kind == Notice::Stopped {
                        NOTICE_LINUX_STOPPED
                    } else {
                        NOTICE_LINUX_APPROVAL
                    },
                    Ordering::Relaxed,
                );
            }
            self.picture = Arc::new(crate::i18n::with_window_language(|| kind.draw()));
            publisher
                .shared
                .force_next_idr
                .store(true, Ordering::SeqCst);
        } else if !super::super::keepalive_due(
            self.sent.elapsed(),
            publisher.shared.force_next_idr.load(Ordering::Relaxed),
            true,
        ) {
            return;
        }
        let (width, height) = (WIDTH as u32, HEIGHT as u32);
        if !super::super::note_frame(publisher, (width, height)) {
            return;
        }
        *number += 1;
        self.sent = Instant::now();
        slot.publish(RawFrame {
            frame_number: *number,
            timestamp: self.sent,
            data: self.picture.clone(),
            width,
            height,
            cached: !fresh,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permission_instructions_have_readable_ink_and_padded_rows() {
        check_frames();
    }

    #[test]
    #[ignore = "requires fontconfig and fonts for all eleven languages"]
    fn approval_and_error_frames_fit_each_language() {
        use crate::i18n::{self, Lang};
        let previous = i18n::active();
        for lang in Lang::ALL {
            i18n::activate(lang);
            if crate::gui::fonts::needs_system_font(lang) {
                assert!(crate::gui::fonts::load(lang).is_some(), "{}", lang.code());
            }
            check_frames();
        }
        i18n::activate(previous);
    }

    fn check_frames() {
        for kind in [Notice::Approve, Notice::SelectNewOutput, Notice::Stopped] {
            let pixels = kind.draw();
            assert_eq!(
                pixels.len(),
                WIDTH * HEIGHT * 4 + crate::capture::FRAME_PADDING
            );
            for (top, bottom) in [(210, 261), (280, 353), (365, 425), (427, 480)] {
                let area = &pixels[top * WIDTH * 4..bottom * WIDTH * 4];
                assert!(
                    area.as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|p| p[1] > 170)
                        .count()
                        > 500,
                    "missing line in {} at {top}",
                    crate::i18n::active().code()
                );
            }
            for row in pixels[..WIDTH * HEIGHT * 4].as_chunks::<{ WIDTH * 4 }>().0 {
                let margin = 48 * 4;
                assert!(
                    row[..margin]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .chain(row[row.len() - margin..].as_chunks::<4>().0)
                        .all(|p| p[1] == 16),
                    "cropped line in {}",
                    crate::i18n::active().code()
                );
            }
        }
    }
}
