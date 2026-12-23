//! What programs get while no device sends a picture: a grey camera, crossed
//! out. Everybody in a call sees it, so it says no name. The host may write a
//! few words below it, for the person in front of the PC.

use super::feed::Size;

pub const BACKGROUND: f32 = 32.0;
const LINES: f32 = 124.0;
const NO_COLOUR: u8 = 128;

/// The still picture in NV12, without padding.
pub fn picture(size: Size) -> Vec<u8> {
    let (width, height) = (size.width as usize, size.height as usize);
    let mut picture = vec![NO_COLOUR; size.bytes()];
    let (luma, _) = picture.split_at_mut(width * height);
    let unit = height as f32;
    for (row, line) in luma.chunks_exact_mut(width).enumerate() {
        let y = (row as f32 + 0.5) / unit - 0.5;
        for (column, dot) in line.iter_mut().enumerate() {
            let x = (column as f32 + 0.5 - width as f32 / 2.0) / unit;
            let cover = (0.5 - distance(x, y) * unit).clamp(0.0, 1.0);
            *dot = (BACKGROUND + (LINES - BACKGROUND) * cover).round() as u8;
        }
    }
    picture
}

/// How far a point is from the drawing, in picture heights; inside it is
/// negative. The origin is the picture's middle.
fn distance(x: f32, y: f32) -> f32 {
    const LINE: f32 = 0.008;
    let body = rounded(x, y - 0.015, 0.17, 0.11, 0.03).min(rounded(x, y + 0.1, 0.055, 0.03, 0.02));
    let lens = x.hypot(y - 0.015) - 0.058;
    let camera = body.abs().min(lens.abs()) - LINE;
    let slash = to_slash(x, y);
    // A gap on both sides keeps the slash apart from the camera's lines.
    camera.max(3.5 * LINE - slash).min(slash - LINE)
}

fn rounded(x: f32, y: f32, half_width: f32, half_height: f32, radius: f32) -> f32 {
    let (dx, dy) = (
        x.abs() - half_width + radius,
        y.abs() - half_height + radius,
    );
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
}

fn to_slash(x: f32, y: f32) -> f32 {
    const HALF: (f32, f32) = (0.2, 0.17);
    let along = (x * HALF.0 + y * HALF.1) / (HALF.0 * HALF.0 + HALF.1 * HALF.1);
    let along = along.clamp(-1.0, 1.0);
    (x - along * HALF.0).hypot(y - along * HALF.1)
}

#[cfg(test)]
mod tests {
    use super::super::feed::SIZES;
    use super::*;

    /// Also writes them as PGM files into the folder `ETERNAL_STILL_DIR` names,
    /// to look at them.
    #[test]
    fn the_still_picture_is_grey_and_has_a_drawing_in_the_middle() {
        for size in SIZES {
            let picture = picture(size);
            assert_eq!(picture.len(), size.bytes());
            let (luma, colour) = picture.split_at((size.width * size.height) as usize);
            assert!(colour.iter().all(|c| *c == NO_COLOUR));
            assert!(luma.contains(&(LINES as u8)));
            // Programs crop to a square or a tall picture: the drawing stays.
            let width = size.width as usize;
            for line in luma.chunks_exact(width) {
                let outside = width / 2 - size.height as usize / 4;
                assert!(line[..outside].iter().all(|l| *l == BACKGROUND as u8));
            }
            if let Some(dir) = std::env::var_os("ETERNAL_STILL_DIR") {
                let mut file = format!("P5 {} {} 255\n", size.width, size.height).into_bytes();
                file.extend_from_slice(luma);
                let path = std::path::Path::new(&dir).join(format!("still-{}.pgm", size.height));
                std::fs::write(path, file).unwrap();
            }
        }
    }
}
