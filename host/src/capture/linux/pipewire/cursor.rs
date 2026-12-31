use super::{color, sys, Arc, Publisher, VideoFormat};
use crate::capture::pointer::{arrow, draw_pointer, PointerImage, Position, SHAPE_COLOR};
use eternal_wire::v2::control::POINTER_MAX_SIDE;
use std::mem::size_of;

const HEADER: usize = size_of::<sys::spa_meta_cursor>();
const BITMAP: usize = size_of::<sys::spa_meta_bitmap>();
pub(super) const fn meta_size(side: u16) -> usize {
    HEADER + BITMAP + 4 * (side as usize).pow(2)
}
pub(super) const META_SIZE: usize = meta_size(POINTER_MAX_SIDE);

#[derive(Clone, PartialEq)]
pub(in crate::capture::linux) struct Sprite {
    image: Arc<PointerImage>,
    left: i32,
    top: i32,
}

impl Sprite {
    /// Draw premultiplied BGRA only until the iPad owns the pointer or
    /// when a viewer doesn't support separate pointer messages.
    pub fn paint(&self, frame: &mut [u8], width: u32, height: u32) {
        draw_pointer(frame, width, height, &self.image, self.left, self.top);
    }
}

fn bitmap(meta: &sys::spa_meta_cursor, bytes: &[u8]) -> Option<PointerImage> {
    let offset = meta.bitmap_offset as usize;
    if offset < HEADER {
        return None;
    }
    let bytes = bytes.get(offset..)?;
    let header = bytes.get(..BITMAP)?;
    // SAFETY: plain integer fields, length checked; SPA permits an unaligned offset.
    let b = unsafe {
        header
            .as_ptr()
            .cast::<sys::spa_meta_bitmap>()
            .read_unaligned()
    };
    let width = u16::try_from(b.size.width).ok()?;
    let height = u16::try_from(b.size.height).ok()?;
    if !(1..=POINTER_MAX_SIDE).contains(&width)
        || !(1..=POINTER_MAX_SIDE).contains(&height)
        || (b.offset as usize) < BITMAP
    {
        return None;
    }
    let hot = (
        u16::try_from(meta.hotspot.x).ok()?,
        u16::try_from(meta.hotspot.y).ok()?,
    );
    if hot.0 >= width || hot.1 >= height {
        return None;
    }
    let stride = usize::try_from(b.stride).ok()?;
    let row = usize::from(width) * 4;
    let data = bytes.get(b.offset as usize..)?;
    if stride < row || usize::from(height) > data.len() / stride {
        return None;
    }
    let mut bytes = Vec::with_capacity(row * usize::from(height));
    for line in data.chunks_exact(stride).take(height as usize) {
        bytes.extend_from_slice(&line[..row]);
    }
    let format = VideoFormat::from_raw(b.format);
    color(format, &mut bytes).ok()?;
    if matches!(format, VideoFormat::BGRx | VideoFormat::RGBx) {
        for p in bytes.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
    }
    Some(PointerImage {
        source_type: SHAPE_COLOR as u8,
        flags: 0,
        width,
        height,
        hot,
        bytes,
    })
}

#[derive(Default)]
pub(super) struct Cursor {
    image: Option<Arc<PointerImage>>,
    received_bitmap: bool,
    at: Option<(i32, i32)>,
    sent: Option<Sprite>,
}

impl Cursor {
    pub fn read(&mut self, bytes: &[u8]) {
        self.at = None;
        let Some(header) = bytes.get(..HEADER) else {
            return;
        };
        // SAFETY: plain integer fields with the exact size checked above.
        let c = unsafe {
            header
                .as_ptr()
                .cast::<sys::spa_meta_cursor>()
                .read_unaligned()
        };
        if c.id == 0 {
            return;
        }
        if c.bitmap_offset != 0 {
            self.received_bitmap = true;
            self.image = bitmap(&c, bytes).map(Arc::new);
        } else if !self.received_bitmap && self.image.is_none() {
            // A new Mutter stream can start with position-only updates
            // until the shape changes. Never borrow an image from another
            // session, or override an explicit empty/hidden bitmap.
            self.image = Some(Arc::new(arrow()));
        }
        self.at = Some((c.position.x, c.position.y));
    }

    /// Mutter can keep sending cursor metadata while a tip is outside
    /// the stream but part of the sprite still overlaps it.
    pub(super) fn hotspot(&self, (w, h): (u32, u32)) -> Option<(i32, i32)> {
        self.image.as_ref()?;
        self.at.filter(|&(x, y)| (x as u32) < w && (y as u32) < h)
    }

    fn here(&self, size: (u32, u32)) -> Option<Sprite> {
        let (x, y) = self.hotspot(size)?;
        let image = self.image.clone()?;
        Some(Sprite {
            left: x - i32::from(image.hot.0),
            top: y - i32::from(image.hot.1),
            image,
        })
    }

    pub fn publish(
        &mut self,
        publisher: Publisher,
        size: (u32, u32),
        marking: bool,
    ) -> Option<Sprite> {
        let shared = publisher.shared;
        let here = if marking { None } else { self.here(size) };
        let separate = shared.session.lock().pointer_session_id().is_some();
        let Some(sprite) = here.as_ref().filter(|_| separate) else {
            if self.sent.take().is_some() || !shared.pointer.withheld() {
                shared.pointer.set_withheld(publisher, true);
            }
            return here;
        };
        if self.sent.as_ref() != Some(sprite) {
            if self.sent.as_ref().is_none_or(|s| s.image != sprite.image) {
                shared.pointer.set_shape(publisher, (*sprite.image).clone());
            }
            shared.pointer.set_position(
                publisher,
                Position {
                    visible: true,
                    x: sprite.left,
                    y: sprite.top,
                    host_time_us: crate::clock::host_now_us(),
                },
            );
            if self.sent.is_none() {
                shared.pointer.set_withheld(publisher, false);
            }
            self.sent = Some(sprite.clone());
        }
        if shared.client_draws_pointer() {
            None
        } else {
            here
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Native SPA fields are all 32-bit words, including the two points.
    fn words(w: &[u32]) -> Vec<u8> {
        w.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }
    fn image() -> Vec<u8> {
        let mut bytes = words(&[
            1,
            0,
            0,
            1,
            1,
            0,
            HEADER as u32,
            VideoFormat::RGBA.as_raw(),
            2,
            1,
            12,
            BITMAP as u32,
        ]);
        bytes.extend([255, 0, 0, 255, 60, 10, 20, 128, 7, 7, 7, 7]);
        bytes
    }

    #[test]
    fn moves_reuse_bitmap_and_clipping_preserves_the_desktop() {
        let mut cursor = Cursor::default();
        cursor.read(&image());
        let sprite = cursor.here((2, 2)).unwrap();
        assert_eq!(sprite.left, -1);
        let mut video = [100; 16];
        sprite.paint(&mut video, 2, 2);
        assert_eq!(&video[8..12], &[69, 59, 109, 100]);
        assert_eq!(video[..8], [100; 8]);
        assert_eq!(video[12..], [100; 4]);
        cursor.read(&words(&[1, 0, 1, 0, 0, 0, 0]));
        assert_eq!(cursor.here((2, 2)).unwrap().left, 0);
        cursor.read(&words(&[1, 0, 2, 0, 0, 0, 0]));
        assert!(cursor.here((2, 2)).is_none());
        cursor.read(&[0; HEADER]);
        assert!(cursor.here((2, 2)).is_none());
    }

    #[test]
    fn a_position_before_the_first_shape_uses_an_arrow_but_a_hidden_cursor_stays_hidden() {
        let motion = words(&[1, 0, 6, 3, 0, 0, 0]);
        let mut c = Cursor::default();
        c.read(&motion);
        assert_eq!(c.hotspot((24, 24)), Some((6, 3)));
        assert_eq!(c.hotspot((6, 24)), None);
        assert_eq!(c.hotspot((24, 3)), None);
        c.read(&words(&[1, 0, u32::MAX, 3, 0, 0, 0]));
        assert_eq!(c.hotspot((24, 24)), None);
        c.read(&motion);
        let initial = c.here((24, 24)).unwrap();
        assert_eq!((initial.left, initial.top), (6, 3));
        assert_eq!(*initial.image, arrow());
        c.read(&image());
        c.read(&motion);
        assert_eq!(c.here((24, 24)).unwrap().left, 5);
        let mut hidden = image();
        hidden[HEADER + 16..HEADER + 20].fill(0);
        c.read(&hidden);
        c.read(&motion);
        assert!(c.here((24, 24)).is_none());
    }

    #[test]
    fn malformed_or_hidden_bitmaps_cannot_reuse_the_previous_cursor() {
        let mut c = Cursor::default();
        let data = image();
        for len in HEADER..data.len() {
            c.read(&data);
            c.read(&data[..len]);
            assert!(c.here((2, 2)).is_none());
        }
        for idx in [4, 6, 7, 8, 9, 10, 11] {
            let mut bad = image();
            bad[4 * idx..][..4].copy_from_slice(&u32::MAX.to_ne_bytes());
            c.read(&bad);
            assert!(c.here((2, 2)).is_none());
        }
    }
}
