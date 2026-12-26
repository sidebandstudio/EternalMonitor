//! Keeps a tap of the Pencil where it began.
//!
//! A tip on glass never rests, and programs that use Windows' own tap
//! recognizer count how much it trembles: on the reference PC one pixel, 240
//! times a second, made a drag of a tap of 120 ms. So the first moves of a
//! contact wait while they stay in a small circle around its start. If it
//! lifts there soon, it was a tap, and they all land where it began. Else they
//! follow at their own places, in order: every sample reaches the PC once,
//! with its own pressure and tilt, and a stroke is drawn from its first point.
//! The down itself never waits.
//!
//! A tip that hasn't left the circle when its contact ends without a lift
//! hasn't done anything yet, so nothing of it may click.
//!
//! Only the caller knows when somebody draws, where a dot has to stay as it
//! was drawn: then nothing here may run.

use std::time::{Duration, Instant};

use eternal_wire::v2::control::InputEvent;

use super::{CaptureGeometry, PHASE_BEGAN, PHASE_ENDED, PHASE_MOVED};

/// A tap stays this near its start: about 0.5 mm on an 11-inch iPad. In
/// widths of the picture, as the PC doesn't know the iPad's size.
const CIRCLE: f64 = 1.0 / 500.0;
/// The longest that moves wait. By then a line at a writing pace is long out
/// of the circle.
const HOLD: Duration = Duration::from_millis(150);

/// The contact whose tip is still where it came down.
#[derive(Debug, Default)]
pub(super) struct PenTaps {
    contact: Option<Contact>,
}

#[derive(Debug)]
struct Contact {
    start: InputEvent,
    began: Instant,
    /// It may still be a tap: its moves wait.
    waits: bool,
    moves: Vec<InputEvent>,
}

/// How far apart two samples are, in widths of the picture.
fn apart(a: &InputEvent, b: &InputEvent, output: CaptureGeometry) -> f64 {
    let shape = f64::from(output.height) / f64::from(output.width.max(1));
    let along = |a: u16, b: u16| (f64::from(a) - f64::from(b)) / 65_535.0;
    along(a.x_norm, b.x_norm).hypot(along(a.y_norm, b.y_norm) * shape)
}

impl PenTaps {
    /// What of the Pencil lands now that `event` came at `now`, in order.
    /// Events are in order and none comes twice.
    pub(super) fn take(
        &mut self,
        event: InputEvent,
        output: CaptureGeometry,
        now: Instant,
    ) -> Vec<InputEvent> {
        let touches = event.input_ver == 1 || event.buttons & 1 != 0;
        if let Some(contact) = self.contact.as_mut().filter(|_| touches) {
            // By the iPad's clock: Wi-Fi can deliver a tap all at once.
            let lasted = event
                .client_time_us
                .saturating_sub(contact.start.client_time_us);
            let near = apart(&event, &contact.start, output) <= CIRCLE;
            contact.waits &= Duration::from_micros(lasted) < HOLD;
            let may_be_tap = near && contact.waits;
            if near && event.phase == PHASE_MOVED {
                contact.moves.push(event);
                if contact.waits {
                    return Vec::new();
                }
                return std::mem::take(&mut contact.moves);
            }
            if may_be_tap && event.phase == PHASE_ENDED {
                let (x_norm, y_norm) = (contact.start.x_norm, contact.start.y_norm);
                let mut land = self.let_go();
                land.push(event);
                for event in &mut land {
                    (event.x_norm, event.y_norm) = (x_norm, y_norm);
                }
                return land;
            }
        }
        let mut land = self.let_go();
        land.push(event);
        if touches && event.phase == PHASE_BEGAN {
            self.contact = Some(Contact {
                start: event,
                began: now,
                waits: true,
                moves: Vec::new(),
            });
        }
        land
    }

    /// The contact ends without a lift: whether its tip was still where it
    /// came down. Its moves that wait are gone then.
    pub(super) fn forget(&mut self) -> bool {
        self.contact.take().is_some()
    }

    /// The moves that wait, where they were: this is no tap.
    pub(super) fn let_go(&mut self) -> Vec<InputEvent> {
        self.contact
            .take()
            .map_or_else(Vec::new, |contact| contact.moves)
    }

    /// Whether moves wait that [`Self::due`] may have to let go.
    pub(super) fn wait(&self) -> bool {
        self.contact
            .as_ref()
            .is_some_and(|contact| !contact.moves.is_empty())
    }

    /// The moves that waited long enough at `now`, with no newer sample.
    pub(super) fn due(&mut self, now: Instant) -> Vec<InputEvent> {
        let over = |contact: &&mut Contact| now.saturating_duration_since(contact.began) >= HOLD;
        self.contact
            .as_mut()
            .filter(over)
            .map_or_else(Vec::new, |contact| {
                contact.waits = false;
                std::mem::take(&mut contact.moves)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::KIND_PENCIL;

    /// How wide the picture is on an 11-inch iPad, in millimetres.
    const WIDTH: f64 = 233.0;
    const RATES: [u32; 3] = [60, 120, 240];
    /// The iPad's own pixels, a plain monitor, a tall one.
    const OUTPUTS: [(u32, u32); 3] = [(2420, 1668), (1920, 1080), (1080, 1920)];

    fn output(size: (u32, u32)) -> CaptureGeometry {
        CaptureGeometry {
            left: -300,
            top: 40,
            width: size.0,
            height: size.1,
        }
    }

    /// One contact, `rate` samples a second: where the tip is, in
    /// millimetres, so many seconds after it came down.
    struct Pencil {
        output: CaptureGeometry,
        rate: u32,
        events: Vec<InputEvent>,
    }

    impl Pencil {
        fn new(size: (u32, u32), rate: u32) -> Self {
            Self {
                output: output(size),
                rate,
                events: Vec::new(),
            }
        }

        fn contact(&mut self, from: f64, lasts: f64, tip: impl Fn(f64) -> (f64, f64)) {
            let samples = (lasts * f64::from(self.rate)).round().max(1.0) as u32;
            for sample in 0..=samples {
                let after = f64::from(sample) / f64::from(self.rate);
                let phase = match sample {
                    0 => PHASE_BEGAN,
                    last if last == samples => PHASE_ENDED,
                    _ => PHASE_MOVED,
                };
                self.event(phase, 1, from + after, tip(after));
            }
        }

        fn event(&mut self, phase: u8, buttons: u8, at: f64, (x, y): (f64, f64)) {
            let shape = f64::from(self.output.height) / f64::from(self.output.width);
            let norm = |mm: f64| (mm * 65_535.0).round() as u16;
            let number = self.events.len() as u32 + 1;
            self.events.push(InputEvent {
                input_ver: 2,
                kind: KIND_PENCIL,
                phase,
                buttons,
                event_id: number,
                x_norm: norm(x / WIDTH),
                y_norm: norm(y / WIDTH / shape),
                pressure_x1000: (number * 37 % 900) as u16,
                scroll_dx: 0,
                scroll_dy: 0,
                keycode: 0,
                modifiers: 0,
                client_time_us: 9_000_000 + (at * 1e6) as u64,
                tilt_x: (number % 60) as i16,
                tilt_y: -((number % 50) as i16),
                roll: None,
            });
        }

        /// What lands, and that nothing waits longer or is further behind
        /// the tip than it may.
        fn lands(&self) -> Vec<InputEvent> {
            let mut taps = PenTaps::default();
            let start = Instant::now();
            let mut landed: Vec<InputEvent> = Vec::new();
            for event in &self.events {
                let now = start + Duration::from_micros(event.client_time_us);
                landed.extend(taps.take(*event, self.output, now));
                let waiting = &self.events[landed.len()..event.event_id as usize];
                if let (Some(first), Some(last)) = (waiting.first(), landed.last()) {
                    let waited = event.client_time_us - first.client_time_us;
                    assert!(Duration::from_micros(waited) < HOLD);
                    assert!(apart(event, last, self.output) <= CIRCLE);
                }
            }
            assert!(!taps.wait());
            // Each sample once, in order, with its own pressure, tilt and time.
            let there = |events: &[InputEvent]| -> Vec<InputEvent> {
                events
                    .iter()
                    .map(|event| InputEvent {
                        x_norm: 0,
                        y_norm: 0,
                        ..*event
                    })
                    .collect()
            };
            assert_eq!(there(&landed), there(&self.events));
            landed
        }
    }

    fn everywhere(test: impl Fn(Pencil)) {
        for size in OUTPUTS {
            for rate in RATES {
                test(Pencil::new(size, rate));
            }
        }
    }

    fn places(events: &[InputEvent]) -> std::collections::BTreeSet<(u16, u16)> {
        events
            .iter()
            .filter(|event| event.buttons & 1 != 0)
            .map(|event| (event.x_norm, event.y_norm))
            .collect()
    }

    /// Trembles by `mm` around where it came down.
    fn trembles(at: (f64, f64), mm: f64) -> impl Fn(f64) -> (f64, f64) {
        move |after| {
            let turn = after * 230.0;
            (at.0 + mm * turn.sin(), at.1 + mm * (turn * 0.7).sin())
        }
    }

    #[test]
    fn a_tap_lands_on_one_spot() {
        for (lasts, mm) in [(0.03, 0.0), (0.06, 0.2), (0.1, 0.3), (0.14, 0.3)] {
            everywhere(|mut pencil| {
                pencil.contact(0.0, lasts, trembles((80.0, 60.0), mm));
                let landed = pencil.lands();
                assert_eq!(places(&landed).len(), 1);
                assert_eq!(landed[0], pencil.events[0]);
            });
        }
    }

    /// The second tap stays where it is: two dots are two dots.
    #[test]
    fn two_taps_land_on_two_spots() {
        everywhere(|mut pencil| {
            pencil.contact(0.0, 0.07, trembles((80.0, 60.0), 0.2));
            pencil.event(PHASE_MOVED, 0, 0.1, (85.0, 62.0));
            pencil.event(PHASE_ENDED, 0, 0.12, (85.0, 62.0));
            pencil.contact(0.19, 0.07, trembles((81.0, 60.0), 0.2));
            let landed = pencil.lands();
            assert_eq!(places(&landed).len(), 2);
            let hovers = |events: &[InputEvent]| -> Vec<InputEvent> {
                let hover = events.iter().filter(|event| event.buttons == 0);
                hover.copied().collect()
            };
            assert_eq!(hovers(&landed), hovers(&pencil.events));
        });
    }

    /// Whatever leaves the circle, or takes its time, is drawn as it was.
    #[test]
    fn strokes_are_drawn_exactly() {
        type Tip = fn(f64) -> (f64, f64);
        let strokes: [(&str, f64, Tip); 9] = [
            ("hatching of 2 mm", 0.03, |t| (90.0 + 67.0 * t, 50.0)),
            ("hatching of 4 mm", 0.05, |t| {
                (90.0 + 57.0 * t, 50.0 - 57.0 * t)
            }),
            ("a slow start", 0.8, |t| (90.0 + 9.0 * t * t, 50.0)),
            ("a crawl", 1.0, |t| (90.0, 50.0 + 1.5 * t)),
            ("a small e", 0.25, |t| {
                (90.0 - (t * 25.0).cos(), 50.0 - (t * 25.0).sin())
            }),
            ("a small i", 0.09, |t| (90.0 + 1.0 * t, 50.0 + 17.0 * t)),
            ("a comma", 0.06, |t| (90.0 - 8.0 * t, 50.0 + 14.0 * t)),
            ("a slow press", 0.3, |t| {
                (90.0 + 0.3 * (t * 90.0).sin(), 50.0)
            }),
            ("a press for the right click", 1.2, |t| {
                (90.0 + 0.2 * (t * 60.0).sin(), 50.0)
            }),
        ];
        for (name, lasts, tip) in strokes {
            everywhere(|mut pencil| {
                pencil.contact(0.0, lasts, tip);
                assert_eq!(pencil.lands(), pencil.events, "{name}");
            });
        }
    }

    /// The first sample outside the circle brings all before it.
    #[test]
    fn a_line_waits_for_a_moment_only() {
        let mut pencil = Pencil::new(OUTPUTS[0], 240);
        pencil.contact(0.0, 0.3, |t| (90.0 + 30.0 * t, 50.0));
        let mut taps = PenTaps::default();
        let now = Instant::now();
        let landed: Vec<usize> = pencil
            .events
            .iter()
            .map(|event| taps.take(*event, pencil.output, now).len())
            .collect();
        // At a writing pace of 30 mm a second: 17 ms.
        assert_eq!(landed[..6], [1, 0, 0, 0, 4, 1]);
        assert!(landed[5..].iter().all(|&events| events == 1));
    }

    #[test]
    fn a_tip_that_rests_waits_no_longer_than_it_may() {
        let mut pencil = Pencil::new(OUTPUTS[0], 240);
        pencil.contact(0.0, 0.02, trembles((80.0, 60.0), 0.2));
        let (now, ms) = (Instant::now(), Duration::from_millis);
        let mut taps = PenTaps::default();
        taps.take(pencil.events[0], pencil.output, now);
        assert!(!taps.wait() && taps.due(now + ms(10)).is_empty());
        for event in &pencil.events[1..4] {
            assert!(taps.take(*event, pencil.output, now + ms(12)).is_empty());
        }
        assert!(taps.wait() && taps.due(now + ms(149)).is_empty());
        assert_eq!(taps.due(now + ms(150)), pencil.events[1..4]);
        // The rest of it is no tap any more.
        assert_eq!(
            taps.take(pencil.events[4], pencil.output, now + ms(151)),
            [pencil.events[4]]
        );
    }

    /// However long it rests. A contact that left, or that already ended, is
    /// not forgotten, wherever the tip is by then.
    #[test]
    fn only_a_tip_that_never_left_its_place_is_forgotten() {
        type Tip = fn(f64) -> (f64, f64);
        let cases: [(&str, f64, Tip, bool); 4] = [
            ("a tap", 0.06, |t| (80.0 + t, 60.0), true),
            ("a rest", 2.0, |t| (80.0 + 0.3 * t.sin(), 60.0), true),
            ("a line", 0.1, |t| (80.0 + 40.0 * t, 60.0), false),
            (
                "back again",
                1.0,
                |t| (80.0 + 9.0 * t * (1.0 - t), 60.0),
                false,
            ),
        ];
        for (name, lasts, tip, forgotten) in cases {
            everywhere(|mut pencil| {
                pencil.contact(0.0, lasts, tip);
                let lift = pencil.events.pop().unwrap();
                let rested = || {
                    let mut taps = PenTaps::default();
                    let start = Instant::now();
                    for event in &pencil.events {
                        let now = start + Duration::from_micros(event.client_time_us);
                        taps.take(*event, pencil.output, now);
                        taps.due(now);
                    }
                    taps
                };
                let mut taps = rested();
                assert_eq!(taps.forget(), forgotten, "{name}");
                assert!(!taps.wait() && !taps.forget(), "{name}");
                let mut taps = rested();
                taps.take(lift, pencil.output, Instant::now());
                assert!(!taps.forget(), "{name}, lifted");
            });
        }
    }

    /// Wi-Fi can lose the lift, or iPadOS can take the touch away.
    #[test]
    fn a_contact_that_ends_otherwise_keeps_its_places() {
        for (phase, buttons) in [(3, 1), (PHASE_MOVED, 0), (PHASE_BEGAN, 1)] {
            let mut pencil = Pencil::new(OUTPUTS[0], 240);
            pencil.contact(0.0, 0.03, trembles((80.0, 60.0), 0.2));
            pencil.events.pop();
            pencil.event(phase, buttons, 0.05, (80.1, 60.0));
            assert_eq!(pencil.lands(), pencil.events);
        }
    }
}
