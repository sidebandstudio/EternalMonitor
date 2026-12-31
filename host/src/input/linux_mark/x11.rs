use super::*;
use x11rb::{
    connection::Connection,
    protocol::{
        shape::{ConnectionExt as _, SK, SO},
        xproto::{
            ClipOrdering, ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux,
            Rectangle, StackMode, WindowClass,
        },
    },
    rust_connection::RustConnection,
};

pub(super) struct Overlay {
    conn: RustConnection,
    window: u32,
    yellow: u32,
}

impl Overlay {
    pub(super) fn new() -> Result<Self> {
        let (conn, index) = x11rb::connect(None)?;
        let screen = &conn.setup().roots[index];
        let size = side(DPI) as u16;
        let window = conn.generate_id()?;
        let yellow = conn
            .alloc_color(screen.default_colormap, 232 * 257, 65535, 71 * 257)?
            .reply()?
            .pixel;
        conn.create_window(
            screen.root_depth,
            window,
            screen.root,
            0,
            0,
            size,
            size,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new().override_redirect(1),
        )?
        .check()?;
        conn.shape_rectangles(
            SO::SET,
            SK::INPUT,
            ClipOrdering::UNSORTED,
            window,
            0,
            0,
            &[],
        )?
        .check()?;
        Ok(Self {
            conn,
            window,
            yellow,
        })
    }

    fn paint(&self, faint: bool) -> Result<()> {
        // A shaped window also works on X servers without a compositor.
        let c = &self.conn;
        let size = side(DPI) as u16;
        let pixmap = c.generate_id()?;
        let gc = c.generate_id()?;
        let depth = c.get_geometry(self.window)?.reply()?.depth;
        c.create_pixmap(depth, pixmap, self.window, size, size)?;
        c.create_gc(gc, pixmap, &CreateGCAux::new().foreground(0))?;
        c.poly_fill_rectangle(
            pixmap,
            gc,
            &[Rectangle {
                x: 0,
                y: 0,
                width: size,
                height: size,
            }],
        )?;
        let mut mask = vec![];
        let mut line = vec![];
        for (i, pixel) in pixels(false).iter().enumerate() {
            let x = (i % size as usize) as i16;
            let y = (i / size as usize) as i16;
            let point = Rectangle {
                x,
                y,
                width: 1,
                height: 1,
            };
            if if faint {
                pixel[1] >= 140 && (x + y) % 2 == 0
            } else {
                pixel[3] >= 70
            } {
                mask.push(point);
            }
            if pixel[1] >= 110 {
                line.push(point);
            }
        }
        c.change_gc(
            gc,
            &x11rb::protocol::xproto::ChangeGCAux::new().foreground(self.yellow),
        )?;
        c.poly_fill_rectangle(pixmap, gc, &line)?;
        c.free_gc(gc)?;
        c.change_window_attributes(
            self.window,
            &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().background_pixmap(pixmap),
        )?;
        c.free_pixmap(pixmap)?;
        c.shape_rectangles(
            SO::SET,
            SK::BOUNDING,
            ClipOrdering::UNSORTED,
            self.window,
            0,
            0,
            &mask,
        )?
        .check()?;
        c.clear_area(false, self.window, 0, 0, 0, 0)?;
        Ok(())
    }
}

impl Surface for Overlay {
    fn show(&mut self, step: Step, place: Place, look: Look) -> Result<()> {
        if step == Step::Hide {
            self.conn.unmap_window(self.window)?;
        } else {
            if matches!(step, Step::Paint { .. }) {
                self.paint(look == Look::Faint)?;
            }
            let offset = side(DPI) / 2;
            self.conn.configure_window(
                self.window,
                &ConfigureWindowAux::new()
                    .x(place.x - offset)
                    .y(place.y - offset)
                    .stack_mode(StackMode::ABOVE),
            )?;
            if step == (Step::Paint { appears: true }) {
                self.conn.map_window(self.window)?;
            }
        }
        self.conn.flush()?;
        Ok(())
    }
}
