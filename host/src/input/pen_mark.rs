//! The ring around the Pencil on the monitor a graphics tablet draws on:
//! Windows' own dot is tiny there. While the Pencil hovers the ring shows
//! where it is, and once the tip is down it steps back.
//!
//! The input thread only leaves the newest place here and goes on. The
//! ring's window lives on a thread of its own, so nothing
//! about it can hold up the pen.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
#[cfg(any(windows, target_os = "linux", test))]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use super::linux_mark as native_mark;
#[cfg(windows)]
use super::windows_mark as native_mark;
use super::{PenPhase, PenSample};

/// The ring stays back this long after the tip lifts, so it doesn't blink
/// between the strokes of a word.
#[cfg(any(windows, target_os = "linux", test))]
const LINGER: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Pen {
    Away = 0,
    Hovers = 1,
    Touches = 2,
    /// Up again. A Pencil that can't hover says nothing more.
    Lifted = 3,
    /// No Pencil will come any more.
    Over = 4,
}

/// Where the pen is, in desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    pub pen: Pen,
    pub x: i32,
    pub y: i32,
}

impl Place {
    const AWAY: Self = Self {
        pen: Pen::Away,
        x: 0,
        y: 0,
    };

    /// In one number, which is written and read at once. Windows' desktop
    /// ends long before 28 bits do.
    fn pack(self) -> u64 {
        let part = |at: i32| u64::from(at as u32 & 0xFFF_FFFF);
        (self.pen as u64) << 56 | part(self.x) << 28 | part(self.y)
    }

    #[cfg(any(windows, target_os = "linux", test))]
    fn unpack(packed: u64) -> Self {
        let part = |bits: u64| ((bits as u32) << 4) as i32 >> 4;
        Self {
            pen: match packed >> 56 {
                1 => Pen::Hovers,
                2 => Pen::Touches,
                3 => Pen::Lifted,
                4 => Pen::Over,
                _ => Pen::Away,
            },
            x: part(packed >> 28),
            y: part(packed),
        }
    }
}

impl From<PenSample> for Place {
    fn from(sample: PenSample) -> Self {
        Self {
            pen: match sample.phase {
                PenPhase::Hover => Pen::Hovers,
                PenPhase::Down | PenPhase::Move => Pen::Touches,
                PenPhase::Up => Pen::Lifted,
                PenPhase::Cancel | PenPhase::Forget | PenPhase::Leave => Pen::Away,
            },
            x: sample.x,
            y: sample.y,
        }
    }
}

/// The newest place, from the input thread to the ring's.
#[derive(Debug, Default)]
pub(super) struct Newest(AtomicU64);

impl Newest {
    /// Whether it is another one than before.
    fn put(&self, place: Place) -> bool {
        let packed = place.pack();
        self.0.swap(packed, Ordering::SeqCst) != packed
    }

    #[cfg(any(windows, target_os = "linux", test))]
    pub(super) fn get(&self) -> Place {
        Place::unpack(self.0.load(Ordering::SeqCst))
    }
}

/// The input thread's side.
#[derive(Debug, Default)]
pub(super) struct PenMark {
    on: bool,
    newest: Arc<Newest>,
    #[cfg(any(windows, target_os = "linux"))]
    window: Option<native_mark::Window>,
}

impl PenMark {
    /// Whether samples from here on get a ring.
    pub(super) fn turn(&mut self, on: bool) {
        if std::mem::replace(&mut self.on, on) == on {
            return;
        }
        #[cfg(any(windows, target_os = "linux"))]
        if on && self.window.is_none() {
            self.window = native_mark::Window::open(Arc::clone(&self.newest));
        }
        if !on {
            self.put(Place::AWAY);
        }
    }

    pub(super) fn follow(&self, sample: PenSample) {
        if self.on {
            self.put(sample.into());
        }
    }

    /// The pen left without a sample that says so.
    pub(super) fn leave(&self) {
        self.put(Place::AWAY);
    }

    fn put(&self, place: Place) {
        if self.newest.put(place) {
            #[cfg(any(windows, target_os = "linux"))]
            if let Some(window) = &self.window {
                window.wake();
            }
        }
    }

    #[cfg(test)]
    pub(super) fn place(&self) -> Place {
        self.newest.get()
    }
}

impl Drop for PenMark {
    fn drop(&mut self) {
        self.put(Place {
            pen: Pen::Over,
            ..Place::AWAY
        });
    }
}

#[cfg(any(windows, target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    Hidden,
    /// Stepped back, under a tip that draws.
    Faint,
    Clear,
}

/// How the ring looks from one place of the pen to the next.
#[cfg(any(windows, target_os = "linux", test))]
#[derive(Debug, Default)]
pub(super) struct Ring {
    /// When the tip was last seen on the glass.
    touched: Option<Instant>,
}

#[cfg(any(windows, target_os = "linux", test))]
impl Ring {
    /// How it looks now, and when to ask again though the pen says nothing.
    pub(super) fn look(&mut self, pen: Pen, now: Instant) -> (Look, Option<Instant>) {
        let until = self
            .touched
            .map(|touched| touched + LINGER)
            .filter(|until| *until > now);
        match (pen, until) {
            (Pen::Away | Pen::Over, _) => {
                self.touched = None;
                (Look::Hidden, None)
            }
            (Pen::Touches, _) => {
                self.touched = Some(now);
                (Look::Faint, None)
            }
            (Pen::Hovers | Pen::Lifted, Some(until)) => (Look::Faint, Some(until)),
            (Pen::Hovers, None) => (Look::Clear, None),
            (Pen::Lifted, None) => (Look::Hidden, None),
        }
    }
}

/// What the ring's window has to do next.
#[cfg(any(windows, target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Nothing,
    Hide,
    /// A new picture, and above everything again if it wasn't there.
    Paint {
        appears: bool,
    },
    Move,
}

/// What the ring's window showed last.
#[cfg(any(windows, target_os = "linux", test))]
#[derive(Debug, Default)]
pub(super) struct Shown {
    /// `None` while nobody knows, before the first step and after a refusal.
    look: Option<Look>,
    pub at: (i32, i32),
    pub dpi: u32,
}

#[cfg(any(windows, target_os = "linux", test))]
impl Shown {
    pub(super) fn step(&mut self, look: Look, at: (i32, i32), dpi: u32) -> Step {
        let before = self.look.replace(look);
        if look == Look::Hidden {
            return if before == Some(look) {
                Step::Nothing
            } else {
                Step::Hide
            };
        }
        let moved = std::mem::replace(&mut self.at, at) != at;
        let scaled = std::mem::replace(&mut self.dpi, dpi) != dpi;
        if before != Some(look) || scaled {
            let appears = matches!(before, None | Some(Look::Hidden));
            Step::Paint { appears }
        } else if moved {
            Step::Move
        } else {
            Step::Nothing
        }
    }

    /// The desktop refused a step: the next one starts afresh.
    pub(super) fn forget(&mut self) {
        self.look = None;
    }
}

/// The ring's radius and the width of its line, in pixels at 96 dpi.
#[cfg(any(windows, target_os = "linux", test))]
const RADIUS: f32 = 17.0;
#[cfg(any(windows, target_os = "linux", test))]
const LINE: f32 = 2.0;
/// The dark edge on either side of the line, for white paper.
#[cfg(any(windows, target_os = "linux", test))]
const EDGE: f32 = 1.5;

/// The side of the ring's square picture at `dpi`: odd, so that one pixel is
/// its middle.
#[cfg(any(windows, target_os = "linux", test))]
pub(super) fn side(dpi: u32) -> i32 {
    let half = (RADIUS + LINE / 2.0 + EDGE + 1.0) * dpi as f32 / 96.0;
    half.ceil() as i32 * 2 + 1
}

/// The ring's picture, row by row: blue, green, red and alpha, the colours
/// already multiplied by it, as Windows takes them.
#[cfg(any(windows, target_os = "linux", test))]
pub(super) fn picture(dpi: u32) -> Vec<[u8; 4]> {
    const BGR: [f32; 3] = [71.0, 255.0, 232.0];
    let (side, scale) = (side(dpi), dpi as f32 / 96.0);
    let middle = (side / 2) as f32;
    let mut picture = Vec::with_capacity((side * side) as usize);
    for y in 0..side {
        for x in 0..side {
            let from_line = ((x as f32 - middle).hypot(y as f32 - middle) - RADIUS * scale).abs();
            let covers = |half: f32| (half * scale + 0.5 - from_line).clamp(0.0, 1.0);
            let line = covers(LINE / 2.0);
            let edge = covers(LINE / 2.0 + EDGE) * 0.55 * (1.0 - line);
            let [b, g, r] = BGR.map(|part| (part * line).round() as u8);
            picture.push([b, g, r, ((line + edge) * 255.0).round() as u8]);
        }
    }
    picture
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_left_of_and_above_the_main_monitor_arrives_as_it_is() {
        for (x, y) in [(0, 0), (-1, -2160), (-32768, 32767), (7679, -1)] {
            for pen in [Pen::Away, Pen::Hovers, Pen::Touches, Pen::Lifted, Pen::Over] {
                let place = Place { pen, x, y };
                assert_eq!(Place::unpack(place.pack()), place);
            }
        }
    }

    #[test]
    fn a_relay_marks_the_pen_only_while_it_should() {
        use super::super::{CaptureGeometry, InputRelay, KIND_PENCIL, PHASE_MOVED};
        let output = CaptureGeometry {
            left: -1920,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let hover = |event_id| eternal_wire::v2::control::InputEvent {
            input_ver: 2,
            kind: KIND_PENCIL,
            phase: PHASE_MOVED,
            buttons: 0,
            event_id,
            x_norm: 0,
            y_norm: u16::MAX,
            pressure_x1000: 0,
            scroll_dx: 0,
            scroll_dy: 0,
            keycode: 0,
            modifiers: 0,
            client_time_us: 0,
            tilt_x: 0,
            tilt_y: 0,
        };
        let mut relay = InputRelay::default();
        relay.relay(1, &hover(1), output);
        assert_eq!(relay.mark.place().pen, Pen::Away, "not in Second screen");
        relay.mark_pen(true);
        relay.relay(1, &hover(2), output);
        let there = Place {
            pen: Pen::Hovers,
            x: -1920,
            y: 1079,
        };
        assert_eq!(relay.mark.place(), there);
        relay.reset();
        assert_eq!(relay.mark.place().pen, Pen::Away, "the session ended");
        relay.relay(2, &hover(1), output);
        assert_eq!(relay.mark.place(), there);
        relay.mark_pen(false);
        assert_eq!(relay.mark.place().pen, Pen::Away, "switched off");
    }

    #[test]
    fn the_ring_steps_back_for_a_stroke_and_goes_with_the_pencil() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut ring = Ring::default();
        assert_eq!(ring.look(Pen::Hovers, start), (Look::Clear, None));
        assert_eq!(ring.look(Pen::Touches, at(10)), (Look::Faint, None));
        // Between two strokes it doesn't come back.
        let back = at(20) + LINGER;
        assert_eq!(ring.look(Pen::Touches, at(20)), (Look::Faint, None));
        assert_eq!(ring.look(Pen::Hovers, at(100)), (Look::Faint, Some(back)));
        assert_eq!(ring.look(Pen::Hovers, back), (Look::Clear, None));
        // A Pencil that can't hover leaves nothing on the screen.
        ring.look(Pen::Touches, at(1000));
        let gone = at(1000) + LINGER;
        assert_eq!(ring.look(Pen::Lifted, at(1001)), (Look::Faint, Some(gone)));
        assert_eq!(ring.look(Pen::Lifted, gone), (Look::Hidden, None));
        ring.look(Pen::Touches, at(2000));
        assert_eq!(ring.look(Pen::Away, at(2001)), (Look::Hidden, None));
        assert_eq!(ring.look(Pen::Hovers, at(2002)), (Look::Clear, None));
    }

    #[test]
    fn after_a_refusal_the_ring_is_painted_anew_or_hidden() {
        let (here, there) = ((400, 300), (401, 300));
        let mut shown = Shown::default();
        let anew = Step::Paint { appears: true };
        assert_eq!(shown.step(Look::Clear, here, 96), anew);
        assert_eq!(shown.step(Look::Clear, here, 96), Step::Nothing);
        assert_eq!(shown.step(Look::Clear, there, 96), Step::Move);
        shown.forget();
        assert_eq!(shown.step(Look::Clear, there, 96), anew);
        let steps_back = Step::Paint { appears: false };
        assert_eq!(shown.step(Look::Faint, there, 96), steps_back);
        // It may still be on the screen.
        shown.forget();
        assert_eq!(shown.step(Look::Hidden, there, 96), Step::Hide);
        assert_eq!(shown.step(Look::Hidden, here, 96), Step::Nothing);
    }

    #[test]
    fn the_picture_is_a_ring_around_its_middle_pixel_at_every_scale() {
        for dpi in [96, 120, 144, 192, 288] {
            let (side, picture) = (side(dpi), picture(dpi));
            assert_eq!(picture.len(), (side * side) as usize);
            let alpha = |x: i32, y: i32| picture[(y * side + x) as usize][3];
            let middle = side / 2;
            let radius = (RADIUS * dpi as f32 / 96.0).round() as i32;
            assert_eq!(alpha(middle, middle), 0, "nothing covers the tip");
            for (x, y) in [(radius, 0), (-radius, 0), (0, radius), (0, -radius)] {
                assert!(alpha(middle + x, middle + y) > 200, "{dpi}");
            }
            assert!((0..side).all(|at| alpha(at, 0) == 0 && alpha(0, at) == 0));
            assert!(picture
                .iter()
                .all(|[b, g, r, a]| b <= a && g <= a && r <= a));
        }
    }
}
