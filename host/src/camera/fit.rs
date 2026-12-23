//! From a device's picture to one of the sizes a program can take.

use eternal_wire::camera::feed::Size;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::frame::Video;
use ffmpeg_next::software::scaling::{Context, Flags};

/// Fills the program's picture when at least this much of the device's stays
/// visible. An upright phone would lose most of its picture, so it stands
/// between two bars.
const KEEP_AT_LEAST: f64 = 0.7;
const BLACK: u8 = 16;
const NO_COLOUR: u8 = 128;

/// Scales and places pictures, for the shape of the last one.
#[derive(Default)]
pub struct Fit {
    scaler: Option<Context>,
    scaled: Option<Video>,
}

impl Fit {
    /// Draws `from` into `to`, NV12 of `size` without padding.
    pub fn draw(
        &mut self,
        from: &Video,
        size: Size,
        to: &mut [u8],
    ) -> Result<(), ffmpeg_next::Error> {
        let (width, height) = scaled_size((from.width(), from.height()), size);
        let fits = |scaler: &Context| {
            let (input, output) = (scaler.input(), scaler.output());
            (input.format, input.width, input.height)
                == (from.format(), from.width(), from.height())
                && (output.width, output.height) == (width, height)
        };
        if !self.scaler.as_ref().is_some_and(fits) {
            self.scaler = Some(Context::get(
                from.format(),
                from.width(),
                from.height(),
                Pixel::NV12,
                width,
                height,
                Flags::BILINEAR,
            )?);
            self.scaled = None;
        }
        let scaler = self.scaler.as_mut().ok_or(ffmpeg_next::Error::Bug)?;
        let scaled = self
            .scaled
            .get_or_insert_with(|| Video::new(Pixel::NV12, width, height));
        scaler.run(from, scaled)?;

        let (luma, colour) = to.split_at_mut(size.width as usize * size.height as usize);
        let (width, height) = (width as usize, height as usize);
        let line = size.width as usize;
        // Two bytes of colour stand for two dots, so a row is as wide as
        // luma's, and there are half as many.
        for (plane, rows, to, empty) in
            [(0, height, luma, BLACK), (1, height / 2, colour, NO_COLOUR)]
        {
            place(
                (scaled.data(plane), scaled.stride(plane), width, rows),
                (to, line),
                empty,
            );
        }
        Ok(())
    }
}

/// Puts the middle of one plane into the middle of another.
fn place(
    (from, stride, width, height): (&[u8], usize, usize, usize),
    (to, line): (&mut [u8], usize),
    empty: u8,
) {
    let rows = to.len() / line;
    let across = width.min(line);
    // Even, so that both halves of a colour stay together.
    let (from_x, to_x) = (((width - across) / 2) & !1, ((line - across) / 2) & !1);
    let down = height.min(rows);
    let (from_y, to_y) = ((height - down) / 2, (rows - down) / 2);
    for (row, out) in to.chunks_exact_mut(line).enumerate() {
        match row.checked_sub(to_y).filter(|row| *row < down) {
            Some(row) => {
                let start = (from_y + row) * stride + from_x;
                out[..to_x].fill(empty);
                out[to_x..to_x + across].copy_from_slice(&from[start..start + across]);
                out[to_x + across..].fill(empty);
            }
            None => out.fill(empty),
        }
    }
}

/// How large the device's picture is drawn: larger than the program's where it
/// is cropped, smaller where it gets bars.
fn scaled_size((width, height): (u32, u32), size: Size) -> (u32, u32) {
    let (across, down) = (
        f64::from(size.width) / f64::from(width),
        f64::from(size.height) / f64::from(height),
    );
    let (fit, fill) = (across.min(down), across.max(down));
    let scale = if fit / fill >= KEEP_AT_LEAST {
        fill
    } else {
        fit
    };
    // Multiples of four: also half the rows, for colour, are then even.
    let round = |length: u32| (((f64::from(length) * scale / 4.0).round() as u32) * 4).max(4);
    (round(width), round(height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use eternal_wire::camera::feed::SIZES;

    /// Light grows from left to right, colour from top to bottom.
    fn picture(width: u32, height: u32) -> Video {
        let mut picture = Video::new(Pixel::YUV420P, width, height);
        for plane in 0..3 {
            let stride = picture.stride(plane);
            let shift = u32::from(plane > 0);
            let (width, height) = (width >> shift, height >> shift);
            for (row, line) in picture
                .data_mut(plane)
                .chunks_mut(stride)
                .take(height as usize)
                .enumerate()
            {
                for (column, dot) in line[..width as usize].iter_mut().enumerate() {
                    *dot = match plane {
                        0 => 40 + (160 * column as u32 / width) as u8,
                        1 => 60 + (120 * row as u32 / height) as u8,
                        _ => 200,
                    };
                }
            }
        }
        picture
    }

    fn drawn(from: &Video, size: Size) -> (Vec<u8>, Vec<u8>) {
        let mut to = vec![0; size.bytes()];
        Fit::default().draw(from, size, &mut to).unwrap();
        let colour = to.split_off((size.width * size.height) as usize);
        (to, colour)
    }

    fn close(got: u8, wanted: u8) -> bool {
        got.abs_diff(wanted) <= 3
    }

    #[test]
    fn a_wide_picture_fills_every_size() {
        let from = picture(1920, 1080);
        for size in SIZES {
            let (luma, colour) = drawn(&from, size);
            let (width, height) = (size.width as usize, size.height as usize);
            // 4:3 loses an eighth of the width on each side.
            let cut = if width * 9 == height * 16 { 0 } else { 20 };
            let middle = &luma[height / 2 * width..][..width];
            assert!(close(middle[2], 40 + cut), "{size:?} {}", middle[2]);
            assert!(close(middle[width - 3], 199 - cut), "{size:?}");
            assert!(close(middle[width / 2], 120));
            assert!(close(colour[0], 60) && close(colour[1], 200));
            assert!(close(colour[(height / 2 - 1) * width], 179));
        }
    }

    #[test]
    fn an_upright_picture_stays_whole_between_bars() {
        let from = picture(1080, 1920);
        for size in SIZES {
            let (luma, colour) = drawn(&from, size);
            let (width, height) = (size.width as usize, size.height as usize);
            let across = height * 9 / 16;
            let bar = (width - across) / 2;
            for row in [0, height / 2, height - 1] {
                let line = &luma[row * width..][..width];
                assert!(line[..bar - 4].iter().all(|l| *l == BLACK), "{size:?}");
                assert!(line[width - bar + 4..].iter().all(|l| *l == BLACK));
                assert!(close(line[bar + 4], 42), "{size:?} {}", line[bar + 4]);
                assert!(close(line[width / 2], 120));
            }
            assert!(colour[..bar - 4].iter().all(|c| *c == NO_COLOUR));
        }
    }

    #[test]
    fn a_change_of_shape_is_followed() {
        let mut fit = Fit::default();
        let size = SIZES[1];
        let mut to = vec![0; size.bytes()];
        for (width, height) in [(1920, 1080), (1080, 1920), (1280, 720), (1440, 1080)] {
            let from = picture(width, height);
            fit.draw(&from, size, &mut to).unwrap();
            assert_eq!(to[..(1280 * 720)], drawn(&from, size).0);
        }
    }
}
