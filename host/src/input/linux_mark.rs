//! A screen session paints on the transmitted image. In tablet mode there
//! is no image, so use an input-transparent surface on the computer.
mod wayland;
mod x11;

use super::pen_mark::{picture, side, Look, Newest, Pen, Place, Ring, Shown, Step};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::Instant;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const DPI: u32 = 96;
const FAINT: u8 = 70;

fn pixels(faint: bool) -> &'static [[u8; 4]] {
    static CLEAR_PIXELS: OnceLock<Vec<[u8; 4]>> = OnceLock::new();
    static FAINT_PIXELS: OnceLock<Vec<[u8; 4]>> = OnceLock::new();
    if faint {
        FAINT_PIXELS.get_or_init(|| {
            pixels(false)
                .iter()
                .map(|pixel| pixel.map(|c| ((u16::from(c) * u16::from(FAINT) + 127) / 255) as u8))
                .collect()
        })
    } else {
        CLEAR_PIXELS.get_or_init(|| picture(DPI))
    }
}

pub(crate) fn paint_ring(data: &mut [u8], width: u32, height: u32, x: i32, y: i32, faint: bool) {
    let size = side(DPI);
    for (row, line) in pixels(faint).chunks_exact(size as usize).enumerate() {
        let py = y - size / 2 + row as i32;
        if !(0..height as i32).contains(&py) {
            continue;
        }
        for (column, source) in line.iter().enumerate() {
            let px = x - size / 2 + column as i32;
            if source[3] == 0 || !(0..width as i32).contains(&px) {
                continue;
            }
            let index = (py as usize * width as usize + px as usize) * 4;
            let opacity = u16::from(255 - source[3]);
            for (dest, &src) in data[index..index + 3].iter_mut().zip(source) {
                *dest = src.saturating_add(((u16::from(*dest) * opacity + 127) / 255) as u8);
            }
        }
    }
}

trait Surface {
    fn show(&mut self, step: Step, place: Place, look: Look) -> Result<()>;
}

fn surface() -> Result<Box<dyn Surface>> {
    if crate::capture::linux::wayland() {
        match wayland::Overlay::new() {
            Ok(layer) => return Ok(Box::new(layer)),
            Err(e) if std::env::var_os("DISPLAY").is_some() => {
                // XWayland is only used to draw the mark. It is never
                // used to direct input to a Wayland surface.
                tracing::debug!(%e, "Trying XWayland for the Pencil ring");
            }
            Err(e) => return Err(e),
        }
    }
    Ok(Box::new(x11::Overlay::new()?))
}

#[derive(Debug)]
pub(super) struct Window(mpsc::SyncSender<()>);

impl Window {
    pub(super) fn open(newest: Arc<Newest>) -> Option<Self> {
        let (wake, events) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("Pencil ring".into())
            .spawn(move || run(newest, events))
            .ok()?;
        Some(Self(wake))
    }
    pub(super) fn wake(&self) {
        // A pending notification already covers this sample.
        let _ = self.0.try_send(());
    }
}

fn run(newest: Arc<Newest>, events: mpsc::Receiver<()>) {
    let mut ring = Ring::default();
    let mut shown = Shown::default();
    let mut display = None;
    let mut retry = Instant::now();
    loop {
        let place = newest.get();
        if place.pen == Pen::Over {
            break;
        }
        let now = Instant::now();
        let (look, until) = ring.look(place.pen, now);
        if look != Look::Hidden && display.is_none() && now >= retry {
            match surface() {
                Ok(surface) => {
                    display = Some(surface);
                    shown.forget();
                }
                Err(error) => {
                    tracing::warn!(%error, "Could not show the Pencil ring");
                    retry = now + std::time::Duration::from_secs(5);
                }
            }
        }
        let step = shown.step(look, (place.x, place.y), DPI);
        if let Some(layer) = &mut display {
            if step != Step::Nothing {
                if let Err(error) = layer.show(step, place, look) {
                    tracing::warn!(%error, "Lost the Pencil ring");
                    display = None;
                    retry = now + std::time::Duration::from_secs(1);
                }
            }
        }
        if let Some(until) = until {
            if matches!(
                events.recv_timeout(until.saturating_duration_since(Instant::now())),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ) {
                break;
            }
        } else if events.recv().is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn painted_tip_keeps_the_centre_clear_and_clips_at_the_corners() {
        let mut clear = vec![0; 80 * 80 * 4];
        let mut faint = clear.clone();
        paint_ring(&mut clear, 80, 80, 0, 79, false);
        paint_ring(&mut faint, 80, 80, 0, 79, true);
        let bottom = 79 * 80 * 4;
        assert_eq!(clear[bottom..bottom + 4], [0; 4]);
        assert_eq!(clear[bottom + 17 * 4 + 1], 255);
        assert_eq!(faint[bottom + 17 * 4 + 1], FAINT);
        assert_eq!(clear[bottom + 79 * 4..], [0; 4]);
        assert!(clear[..80 * 4].iter().all(|&b| b == 0));
        paint_ring(&mut clear, 80, 80, 79, 0, false);
        assert_eq!(clear[62 * 4 + 1], 255);
    }

    #[test]
    #[ignore = "needs an isolated desktop with a compositor"]
    fn ring_moves_fades_and_leaves_the_desktop() {
        let mut layer = surface().unwrap();
        let mut shown = Shown::default();
        for (x, look) in [
            (240, Look::Clear),
            (360, Look::Clear),
            (360, Look::Faint),
            (360, Look::Hidden),
        ] {
            let place = Place {
                x,
                y: 230,
                pen: Pen::Hovers,
            };
            let step = shown.step(look, (x, place.y), DPI);
            layer.show(step, place, look).unwrap();
            eprintln!("ring {x} {look:?}");
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
    }
}
