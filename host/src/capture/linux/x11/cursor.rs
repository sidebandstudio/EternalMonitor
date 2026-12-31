//! XFixes supplies the cursor independently of the desktop pixels. Leave
//! ximagesrc's cursor on until the viewer acknowledges a complete image.
use super::{CaptureGeometry, Display, Error, RustConnection};
use crate::capture::pointer::{PointerImage, Position, SHAPE_COLOR};
use crate::supervisor::Publisher;
use eternal_wire::v2::control::POINTER_MAX_SIDE;
use gstreamer_app::{gst, prelude::*};
use x11rb::{
    connection::Connection,
    protocol::{xfixes, xproto::ConnectionExt, Event},
};

fn negotiate(connection: &RustConnection) -> Result<(), Error> {
    if xfixes::query_version(connection, 1, 0)?
        .reply()?
        .major_version
        < 1
    {
        return Err("XFixes cursor images unavailable".into());
    }
    Ok(())
}

pub fn available() -> bool {
    x11rb::connect(None).is_ok_and(|(c, _)| negotiate(&c).is_ok())
}

fn relative(area: CaptureGeometry, (x, y): (i16, i16)) -> Option<(i32, i32)> {
    let x = i32::from(x) - area.left;
    let y = i32::from(y) - area.top;
    ((x as u32) < area.width && (y as u32) < area.height).then_some((x, y))
}

fn image(reply: xfixes::GetCursorImageReply) -> Option<PointerImage> {
    let (width, height) = (reply.width, reply.height);
    if !(1..=POINTER_MAX_SIDE).contains(&width)
        || !(1..=POINTER_MAX_SIDE).contains(&height)
        || reply.xhot >= width
        || reply.yhot >= height
        || reply.cursor_image.len() != usize::from(width) * usize::from(height)
    {
        return None;
    }
    // XFixes returns premultiplied ARGB words. The wire takes BGRA bytes.
    Some(PointerImage {
        source_type: SHAPE_COLOR as u8,
        flags: 0,
        width,
        height,
        hot: (reply.xhot, reply.yhot),
        bytes: reply
            .cursor_image
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect(),
    })
}

pub struct Cursor<'a> {
    publisher: Publisher<'a>,
    source: gst::Element,
    embedded: bool,
    hot: Option<(u16, u16)>,
    last: Option<(i32, i32)>,
}

impl<'a> Cursor<'a> {
    pub fn new(
        display: &Display,
        pipeline: &gst::Pipeline,
        publisher: Publisher<'a>,
    ) -> Result<Self, Error> {
        let c = &display.connection;
        negotiate(c)?;
        xfixes::select_cursor_input(c, display.root, xfixes::CursorNotifyMask::DISPLAY_CURSOR)?
            .check()?;
        let source = pipeline
            .by_name("desktop")
            .ok_or("Missing X11 capture source")?;
        publisher.shared.pointer.set_withheld(publisher, true);
        Ok(Self {
            publisher,
            source,
            embedded: true,
            hot: None,
            last: None,
        })
    }

    fn embedded(&mut self, show: bool) {
        if self.embedded != show {
            self.source.set_property("show-pointer", show);
            self.embedded = show;
        }
    }

    fn hide(&mut self) {
        // Never forward a shape or even a coordinate from another monitor.
        // Re-read its image on re-entry, including after a Pencil stroke.
        self.hot = None;
        if self.last.take().is_some() {
            self.publisher
                .shared
                .pointer
                .set_withheld(self.publisher, true);
        }
    }

    pub fn update(&mut self, display: &Display, marking_pen: bool) -> Result<(), Error> {
        let publisher = self.publisher;
        let shared = publisher.shared;
        let c = &display.connection;
        while let Some(event) = c.poll_for_event()? {
            if matches!(event, Event::XfixesCursorNotify(_)) {
                self.hot = None;
            }
        }
        if marking_pen || shared.session.lock().pointer_session_id().is_none() {
            self.hide();
            self.embedded(!marking_pen);
            return Ok(());
        }
        let pointer = c.query_pointer(display.root)?.reply()?;
        let here = relative(display.rect, (pointer.root_x, pointer.root_y));
        let Some(mut point) = here.filter(|_| pointer.same_screen) else {
            self.hide();
            self.embedded(false);
            return Ok(());
        };
        if self.hot.is_none() {
            let reply = xfixes::get_cursor_image(c)?.reply()?;
            // Check the image's own position as well. A mouse can cross
            // the edge between QueryPointer and GetCursorImage.
            let Some(at) = relative(display.rect, (reply.x, reply.y)) else {
                self.hide();
                self.embedded(false);
                return Ok(());
            };
            point = at;
            let Some(shape) = image(reply) else {
                self.hide();
                self.embedded(true);
                return Ok(());
            };
            self.hot = Some(shape.hot);
            shared.pointer.set_shape(publisher, shape);
        }
        let (hx, hy) = self.hot.unwrap();
        let (x, y) = (point.0 - i32::from(hx), point.1 - i32::from(hy));
        let draw = shared.client_draws_pointer();
        if self.last != Some((x, y)) || self.embedded == draw {
            shared.pointer.set_position(
                publisher,
                Position {
                    visible: true,
                    x,
                    y,
                    host_time_us: crate::clock::host_now_us(),
                },
            );
            if self.last.is_none() {
                shared.pointer.set_withheld(publisher, false);
            }
            self.last = Some((x, y));
        }
        self.embedded(!draw);
        Ok(())
    }
}

impl Drop for Cursor<'_> {
    fn drop(&mut self) {
        self.hide();
        self.embedded(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hotspots_inside_the_shared_monitor_are_reported() {
        let area = CaptureGeometry {
            left: 1920,
            top: 80,
            width: 2360,
            height: 1240,
        };
        assert_eq!(relative(area, (1919, 100)), None);
        assert_eq!(relative(area, (1920, 79)), None);
        assert_eq!(relative(area, (1920, 80)), Some((0, 0)));
        assert_eq!(relative(area, (4279, 1319)), Some((2359, 1239)));
        assert_eq!(relative(area, (4280, 1319)), None);
        assert_eq!(relative(area, (4279, 1320)), None);
    }

    #[test]
    fn xfixes_pixels_keep_their_alpha_and_hotspot() {
        let reply = xfixes::GetCursorImageReply {
            width: 2,
            height: 1,
            xhot: 1,
            yhot: 0,
            cursor_image: vec![0x80402010, 0xffaa5500],
            ..Default::default()
        };
        let shape = image(reply.clone()).unwrap();
        assert_eq!(shape.hot, (1, 0));
        assert_eq!(shape.bytes, [16, 32, 64, 128, 0, 85, 170, 255]);
        assert!(image(xfixes::GetCursorImageReply {
            xhot: 2,
            ..reply.clone()
        })
        .is_none());
        assert!(image(xfixes::GetCursorImageReply {
            width: POINTER_MAX_SIDE + 1,
            ..reply.clone()
        })
        .is_none());
        assert!(image(xfixes::GetCursorImageReply {
            cursor_image: vec![0],
            ..reply
        })
        .is_none());
    }
}
