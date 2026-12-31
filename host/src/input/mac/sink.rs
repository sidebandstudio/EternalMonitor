//! The macOS backend on the app's input thread: session order and
//! duplicates, the display input lands on, and [`MacInput`] behind them.
//!
//! Nothing here posts by itself. The app gives the thread `cg::CgPoster`;
//! without one the thread keeps the recorder every test uses.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Instant;

use eternal_wire::v2::control::InputEvent;

use super::display::DisplayBounds;
use super::{MacInjector, MacInput, MacTarget};
use crate::input::injector::Sink;
use crate::input::neutral::{resolve_intents, NormPoint};
use crate::input::{CaptureGeometry, InputOrder};

/// The display whose picture the client sees, by `CGDirectDisplayID`. The
/// capture loop sets it for as long as it streams that display, and `NONE`
/// (`kCGNullDirectDisplay`) for a picture that isn't one: input has nowhere
/// to land then.
#[derive(Debug, Clone, Default)]
pub struct InputDisplay(Arc<AtomicU32>);

impl InputDisplay {
    pub const NONE: u32 = 0;

    pub fn set(&self, display_id: u32) {
        self.0.store(display_id, Ordering::SeqCst);
    }

    pub fn get(&self) -> u32 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Input from one client at a time, posted through `injector`.
pub(crate) struct MacSink<I> {
    input: MacInput,
    injector: I,
    display: InputDisplay,
    /// A display's bounds now, or `None` once it is gone.
    bounds: fn(u32) -> Option<DisplayBounds>,
    session: Option<(u32, InputOrder)>,
    logged: Option<MacTarget>,
}

impl<I: MacInjector> MacSink<I> {
    pub(crate) fn new(
        injector: I,
        display: InputDisplay,
        bounds: fn(u32) -> Option<DisplayBounds>,
    ) -> Self {
        Self {
            input: MacInput::default(),
            injector,
            display,
            bounds,
            session: None,
            logged: None,
        }
    }

    /// Where input lands: the shown display's bounds as they are now, not
    /// when capture started, since a display can be moved meanwhile.
    fn target(&self, output: CaptureGeometry) -> Option<MacTarget> {
        let display_id = self.display.get();
        if display_id == InputDisplay::NONE || output.width == 0 {
            return None;
        }
        let bounds = (self.bounds)(display_id)?;
        Some(MacTarget {
            display_id,
            bounds,
            scale: bounds.width / f64::from(output.width),
        })
    }
}

impl<I: MacInjector> Sink for MacSink<I> {
    fn relay(&mut self, session_id: u32, event: &InputEvent, output: CaptureGeometry, late: bool) {
        if self.session.as_ref().map(|(id, _)| *id) != Some(session_id) {
            Sink::reset(self);
            self.session = Some((session_id, InputOrder::default()));
        }
        let (_, order) = self.session.as_mut().expect("set above");
        if !order.accept(event) {
            return;
        }
        let target = self.target(output);
        if target.is_some() && target != self.logged {
            self.logged = target;
            tracing::info!(session_id, ?target, "Mac input target");
        }
        self.input.deliver(
            &resolve_intents(event),
            target,
            late,
            Instant::now(),
            &mut self.injector,
        );
    }

    fn right_click(&mut self, _: u32, at: NormPoint, output: CaptureGeometry) -> bool {
        let target = self.target(output);
        self.input
            .right_click(at, target, Instant::now(), &mut self.injector)
    }

    fn reset(&mut self) {
        self.input.reset(&mut self.injector);
        self.session = None;
        self.logged = None;
    }

    /// Nothing needs refreshing on a Mac: a held key or button only has to
    /// go up when the Mac locks or Accessibility is taken away or back.
    fn keep_alive(&mut self, _output: Option<CaptureGeometry>) {
        self.input.check(&mut self.injector);
    }

    fn pen_available(&self) -> bool {
        true
    }

    fn spaced_until(&self) -> Option<Instant> {
        None
    }

    fn tick_needed(&self) -> bool {
        self.input.holds()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::mac::{MacEvent, PenStroke};
    use crate::input::neutral::Button;
    use crate::input::KIND_PENCIL;
    use crate::input::{
        InputBlocked, InputThread, KIND_KEY, KIND_SCROLL, KIND_TOUCH, PHASE_BEGAN, PHASE_ENDED,
        PHASE_MOVED,
    };
    use parking_lot::Mutex;
    use std::time::Duration;

    /// Takes the place of `CgPoster`; shared with the test.
    #[derive(Clone, Default)]
    struct Recorder {
        posted: Arc<Mutex<Vec<MacEvent>>>,
        blocked: Arc<Mutex<Option<InputBlocked>>>,
        /// The release, last in the click, cannot be built.
        broken: Arc<Mutex<bool>>,
    }

    impl MacInjector for Recorder {
        fn blocked(&self) -> Option<InputBlocked> {
            *self.blocked.lock()
        }
        fn post(&mut self, event: &MacEvent) {
            self.posted.lock().push(event.clone());
        }
        fn post_click(&mut self, events: &[MacEvent]) -> bool {
            if *self.broken.lock()
                && matches!(
                    events.last(),
                    Some(MacEvent::MouseUp {
                        button: Button::Right,
                        ..
                    })
                )
            {
                return false;
            }
            self.posted.lock().extend_from_slice(events);
            true
        }
    }

    impl Recorder {
        fn take(&self) -> Vec<MacEvent> {
            std::mem::take(&mut self.posted.lock())
        }
    }

    const MAIN: u32 = 1;
    const SECOND: u32 = 7;

    /// A main display at the origin and a Retina second screen beside it.
    fn bounds(display_id: u32) -> Option<DisplayBounds> {
        match display_id {
            MAIN => Some(DisplayBounds {
                x: 0.0,
                y: 0.0,
                width: 2560.0,
                height: 1440.0,
            }),
            SECOND => Some(DisplayBounds {
                x: 2560.0,
                y: 0.0,
                width: 1280.0,
                height: 800.0,
            }),
            _ => None,
        }
    }

    const PICTURE: CaptureGeometry = CaptureGeometry {
        left: 0,
        top: 0,
        width: 2560,
        height: 1600,
    };

    fn event(kind: u8, phase: u8, id: u32) -> InputEvent {
        InputEvent {
            input_ver: if kind == KIND_PENCIL { 2 } else { 1 },
            kind,
            phase,
            buttons: 1,
            event_id: id,
            x_norm: 32_768,
            y_norm: 32_768,
            pressure_x1000: 500,
            scroll_dx: 0,
            scroll_dy: 0,
            keycode: 0x04,
            modifiers: 0,
            client_time_us: 0,
            tilt_x: 0,
            tilt_y: 0,
        }
    }

    struct Fixture {
        sink: MacSink<Recorder>,
        out: Recorder,
        display: InputDisplay,
    }

    impl Fixture {
        fn on(display_id: u32) -> Self {
            let out = Recorder::default();
            let display = InputDisplay::default();
            display.set(display_id);
            Self {
                sink: MacSink::new(out.clone(), display.clone(), bounds),
                out,
                display,
            }
        }

        fn send(&mut self, e: &InputEvent) -> Vec<MacEvent> {
            self.send_as(1, e, false)
        }

        fn late(&mut self, e: &InputEvent) -> Vec<MacEvent> {
            self.send_as(1, e, true)
        }

        fn send_as(&mut self, session: u32, e: &InputEvent, late: bool) -> Vec<MacEvent> {
            self.sink.relay(session, e, PICTURE, late);
            self.out.take()
        }
    }

    fn ups(events: &[MacEvent]) -> usize {
        events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    MacEvent::MouseUp { .. }
                        | MacEvent::Key { down: false, .. }
                        | MacEvent::FlagsChanged { down: false, .. }
                        | MacEvent::Pen {
                            stroke: PenStroke::Up,
                            ..
                        }
                )
            })
            .count()
    }

    #[test]
    fn input_lands_on_the_display_the_picture_is_of() {
        let mut f = Fixture::on(SECOND);
        let second = f.send(&event(KIND_TOUCH, PHASE_MOVED, 1));
        assert!(
            matches!(second[..], [MacEvent::MouseMoved { at, .. }] if at.x > 3199.0 && at.x < 3201.0),
            "{second:?}"
        );
        // Mirroring: the same touch, on the main display.
        f.display.set(MAIN);
        let main = f.send(&event(KIND_TOUCH, PHASE_MOVED, 2));
        assert!(
            matches!(main[..], [MacEvent::MouseMoved { at, .. }] if at.x > 1279.0 && at.x < 1281.0),
            "{main:?}"
        );
    }

    #[test]
    fn a_right_click_is_pressed_and_let_go_where_the_tip_was() {
        let at = NormPoint { x: 32_768, y: 0 };
        let mut f = Fixture::on(SECOND);
        assert!(f.sink.right_click(1, at, PICTURE));
        let events = f.out.take();
        let place = match events[..] {
            [MacEvent::MouseMoved { .. }, MacEvent::MouseDown {
                button: Button::Right,
                at: down,
                ..
            }, MacEvent::MouseUp {
                button: Button::Right,
                at: up,
                ..
            }] if down == up => down,
            _ => panic!("{events:?}"),
        };
        assert!((place.x - 3200.0).abs() < 1.0 && place.y < 1.0, "{place:?}");
        assert!(!f.sink.tick_needed(), "nothing is held");
        for blocked in [InputBlocked::ScreenLocked, InputBlocked::NoPermission] {
            *f.out.blocked.lock() = Some(blocked);
            assert!(!f.sink.right_click(1, at, PICTURE));
        }
        *f.out.blocked.lock() = None;
        f.display.set(InputDisplay::NONE);
        assert!(!f.sink.right_click(1, at, PICTURE), "nowhere to click");
        f.display.set(SECOND);
        *f.out.broken.lock() = true;
        assert!(!f.sink.right_click(1, at, PICTURE), "never posted");
        assert!(f.out.take().is_empty());
    }

    #[test]
    fn a_failed_click_finishes_the_pen_without_counting_a_press() {
        let at = NormPoint { x: 0, y: 0 };
        let mut f = Fixture::on(SECOND);
        f.send(&event(KIND_PENCIL, PHASE_BEGAN, 1));
        *f.out.broken.lock() = true;
        assert!(!f.sink.right_click(1, at, PICTURE));
        assert!(matches!(
            f.out.take()[..],
            [
                MacEvent::Pen {
                    stroke: PenStroke::Up,
                    ..
                },
                MacEvent::TabletProximity { enter: false, .. }
            ]
        ));
        assert!(!f.sink.tick_needed());
        *f.out.broken.lock() = false;
        assert!(f.sink.right_click(1, at, PICTURE));
        assert!(matches!(
            f.out.take()[..],
            [
                MacEvent::MouseMoved { .. },
                MacEvent::MouseDown {
                    button: Button::Right,
                    clicks: 1,
                    ..
                },
                MacEvent::MouseUp {
                    button: Button::Right,
                    clicks: 1,
                    ..
                }
            ]
        ));
    }

    #[test]
    fn a_click_cannot_release_an_existing_right_drag() {
        let mut f = Fixture::on(SECOND);
        f.sink.input.buttons.insert(Button::Right);
        f.sink.input.display = Some(SECOND);
        assert!(!f.sink.right_click(1, NormPoint { x: 0, y: 0 }, PICTURE));
        assert!(f.out.take().is_empty());
        assert!(f.sink.input.buttons.contains(&Button::Right));
    }

    /// Word that the Pencil lifted, or stopped hovering, was lost.
    #[test]
    fn a_right_click_ends_a_lost_pen_and_keeps_what_else_is_held() {
        let at = NormPoint { x: 0, y: 0 };
        for touching in [true, false] {
            let mut f = Fixture::on(SECOND);
            f.send(&event(KIND_KEY, PHASE_BEGAN, 1));
            let mut pen = event(KIND_PENCIL, PHASE_BEGAN, 2);
            if !touching {
                (pen.phase, pen.buttons) = (PHASE_MOVED, 0);
            }
            f.send(&pen);
            // Another finger's button goes on being held.
            f.sink.input.buttons.insert(Button::Left);
            assert!(f.sink.right_click(1, at, PICTURE));
            let events = f.out.take();
            let lifted = events.iter().position(|event| {
                matches!(
                    event,
                    MacEvent::Pen {
                        stroke: PenStroke::Up,
                        ..
                    }
                )
            });
            assert_eq!(lifted, touching.then_some(0), "{events:?}");
            let left = usize::from(touching);
            assert!(
                matches!(events[left], MacEvent::TabletProximity { enter: false, .. }),
                "{events:?}"
            );
            assert!(
                matches!(
                    events[left + 1..],
                    [
                        MacEvent::MouseDragged { .. },
                        MacEvent::MouseDown {
                            button: Button::Right,
                            ..
                        },
                        MacEvent::MouseUp {
                            button: Button::Right,
                            ..
                        }
                    ]
                ),
                "{events:?}"
            );
            // The rest of that stroke doesn't press on the menu; a new one does.
            if touching {
                assert!(f.send(&event(KIND_PENCIL, PHASE_MOVED, 3)).is_empty());
            }
            assert_eq!(f.send(&event(KIND_PENCIL, PHASE_BEGAN, 4)).len(), 2);
            f.send(&event(KIND_PENCIL, PHASE_ENDED, 5));
            assert_eq!(ups(&f.send(&event(KIND_KEY, PHASE_ENDED, 6))), 1);
            assert!(f.sink.input.buttons.contains(&Button::Left));
        }
    }

    #[test]
    fn a_picture_that_is_no_display_or_a_display_that_left_takes_no_input() {
        for display in [InputDisplay::NONE, 99] {
            let mut f = Fixture::on(display);
            assert!(f.send(&event(KIND_TOUCH, PHASE_BEGAN, 1)).is_empty());
            assert!(f.send(&event(KIND_KEY, PHASE_BEGAN, 2)).is_empty());
            assert!(f.send(&event(KIND_PENCIL, PHASE_BEGAN, 3)).is_empty());
        }
        // What was held when it left still goes up.
        let mut f = Fixture::on(SECOND);
        f.send(&event(KIND_TOUCH, PHASE_BEGAN, 1));
        f.send(&event(KIND_KEY, PHASE_BEGAN, 2));
        f.display.set(InputDisplay::NONE);
        assert_eq!(ups(&f.send(&event(KIND_TOUCH, PHASE_ENDED, 3))), 1);
        assert_eq!(ups(&f.send(&event(KIND_KEY, PHASE_ENDED, 4))), 1);
        assert!(!f.sink.tick_needed());
    }

    #[test]
    fn a_press_is_not_dragged_onto_another_display() {
        let mut f = Fixture::on(SECOND);
        f.send(&event(KIND_TOUCH, PHASE_BEGAN, 1));
        f.send(&event(KIND_PENCIL, PHASE_BEGAN, 2));
        f.display.set(MAIN);
        let moved = f.send(&event(KIND_TOUCH, PHASE_MOVED, 3));
        assert_eq!(ups(&moved), 2, "{moved:?}");
        assert!(
            matches!(moved.last(), Some(MacEvent::MouseMoved { .. })),
            "{moved:?}"
        );
        // Nor does the stroke go on there.
        assert!(f.send(&event(KIND_PENCIL, PHASE_MOVED, 4)).is_empty());
        assert_eq!(f.send(&event(KIND_PENCIL, PHASE_BEGAN, 5)).len(), 2);
    }

    #[test]
    fn pen_and_drag_handoffs_are_ordered_even_with_a_lost_release() {
        let mut f = Fixture::on(SECOND);
        f.send(&event(KIND_PENCIL, PHASE_BEGAN, 1));
        let mouse = |phase, id| InputEvent {
            buttons: 4,
            ..event(crate::input::KIND_MOUSE_ABS, phase, id)
        };
        let drag = f.send(&mouse(PHASE_BEGAN, 3));
        assert_eq!(ups(&drag), 1);
        assert!(matches!(
            drag.last(),
            Some(MacEvent::MouseDown {
                button: Button::Middle,
                ..
            })
        ));
        assert!(f.send(&event(KIND_PENCIL, PHASE_MOVED, 2)).is_empty());
        let pen = f.send(&event(KIND_PENCIL, PHASE_BEGAN, 5));
        assert!(matches!(
            pen.first(),
            Some(MacEvent::MouseUp {
                button: Button::Middle,
                ..
            })
        ));
        assert!(f.send(&mouse(PHASE_ENDED, 4)).is_empty());
        let key = |phase, id| InputEvent {
            keycode: 0xe3,
            ..event(KIND_KEY, phase, id)
        };
        f.send(&key(PHASE_ENDED, 7));
        assert!(f.send(&key(PHASE_BEGAN, 6)).is_empty());
        assert!(!f.send(&key(PHASE_BEGAN, 9)).is_empty());
        assert!(f.send(&key(PHASE_ENDED, 8)).is_empty());
        assert_eq!(ups(&f.send(&key(PHASE_ENDED, 10))), 1);
    }

    #[test]
    fn each_edge_lands_once_and_old_pen_samples_never() {
        let mut f = Fixture::on(SECOND);
        let down = event(KIND_TOUCH, PHASE_BEGAN, 1);
        assert_eq!(f.send(&down).len(), 2);
        assert!(f.send(&down).is_empty());
        assert_eq!(f.send(&event(KIND_PENCIL, PHASE_BEGAN, 10)).len(), 2);
        assert_eq!(f.send(&event(KIND_PENCIL, PHASE_MOVED, 12)).len(), 1);
        assert!(f.send(&event(KIND_PENCIL, PHASE_MOVED, 11)).is_empty());
    }

    #[test]
    fn a_new_session_releases_what_the_last_one_held() {
        let mut f = Fixture::on(SECOND);
        f.send(&event(KIND_TOUCH, PHASE_BEGAN, 1));
        f.send(&event(KIND_KEY, PHASE_BEGAN, 2));
        // The new client's numbers start again and are not duplicates.
        let first = f.send_as(2, &event(KIND_TOUCH, PHASE_BEGAN, 1), false);
        assert_eq!(ups(&first[..2]), 2, "{first:?}");
        assert!(matches!(first.last(), Some(MacEvent::MouseDown { .. })));
    }

    #[test]
    fn late_input_only_lifts_what_is_held() {
        let mut f = Fixture::on(SECOND);
        for (id, kind) in [KIND_TOUCH, KIND_KEY, KIND_PENCIL, KIND_SCROLL]
            .into_iter()
            .enumerate()
        {
            let mut e = event(kind, PHASE_BEGAN, id as u32 + 1);
            e.scroll_dy = 40;
            assert!(f.late(&e).is_empty(), "kind {kind}");
        }
        // Their ends, on time, have nothing to lift, and a stroke whose
        // start was late doesn't begin in the middle.
        assert!(f.send(&event(KIND_KEY, PHASE_ENDED, 11)).is_empty());
        assert!(f.send(&event(KIND_PENCIL, PHASE_MOVED, 12)).is_empty());
        assert!(f.send(&event(KIND_PENCIL, PHASE_ENDED, 13)).is_empty());
        // What did go down comes up again, late or not.
        f.send(&event(KIND_TOUCH, PHASE_BEGAN, 14));
        f.send(&event(KIND_KEY, PHASE_BEGAN, 15));
        f.send(&event(KIND_PENCIL, PHASE_BEGAN, 16));
        let mut lifted = Vec::new();
        for (id, kind) in [(17, KIND_TOUCH), (18, KIND_KEY), (19, KIND_PENCIL)] {
            lifted.extend(f.late(&event(kind, PHASE_ENDED, id)));
        }
        assert_eq!(ups(&lifted), 3, "{lifted:?}");
        assert!(!f.sink.tick_needed());
    }

    #[test]
    fn scrolling_follows_the_finger_on_a_retina_picture() {
        // Two captured pixels are one point here.
        let mut f = Fixture::on(SECOND);
        let mut e = event(KIND_SCROLL, PHASE_MOVED, 1);
        e.scroll_dy = 40;
        assert_eq!(
            f.send(&e)[1],
            MacEvent::ScrollPixels {
                dx: 0,
                dy: 20,
                flags: 0
            },
            "half the pixels"
        );
        // A slow scroll adds up instead of vanishing.
        e.scroll_dy = 1;
        assert_eq!(f.send(&e).len(), 1);
        assert_eq!(
            f.send(&e)[1],
            MacEvent::ScrollPixels {
                dx: 0,
                dy: 1,
                flags: 0
            }
        );
    }

    /// Waits for the input thread's tick to notice a change.
    fn soon(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn thread() -> (InputThread, Recorder) {
        let out = Recorder::default();
        let display = InputDisplay::default();
        display.set(SECOND);
        let injector = out.clone();
        let thread = InputThread::with_fake(move || MacSink::new(injector, display, bounds));
        (thread, out)
    }

    #[test]
    fn a_locked_mac_gets_the_releases_at_once_and_nothing_after() {
        let (thread, out) = thread();
        let injector = thread.begin(Arc::default());
        injector.relay(1, event(KIND_TOUCH, PHASE_BEGAN, 1), PICTURE, false);
        injector.relay(1, event(KIND_KEY, PHASE_BEGAN, 2), PICTURE, false);
        assert!(thread.wait_idle(Duration::from_secs(5)));
        assert_eq!(ups(&out.take()), 0);
        // No input comes: the thread notices by itself.
        *out.blocked.lock() = Some(InputBlocked::ScreenLocked);
        soon("released at the lock", || ups(&out.posted.lock()) == 2);
        out.take();
        injector.relay(1, event(KIND_TOUCH, PHASE_MOVED, 3), PICTURE, false);
        injector.relay(1, event(KIND_KEY, PHASE_BEGAN, 4), PICTURE, false);
        assert!(thread.wait_idle(Duration::from_secs(5)));
        assert!(out.take().is_empty());
        // Unlocked: input works again, and nothing is still pressed.
        *out.blocked.lock() = None;
        injector.relay(1, event(KIND_TOUCH, PHASE_MOVED, 5), PICTURE, false);
        assert!(thread.wait_idle(Duration::from_secs(5)));
        assert!(matches!(out.take()[..], [MacEvent::MouseMoved { .. }]));
    }

    #[test]
    fn without_accessibility_releases_wait_until_it_is_back() {
        let (thread, out) = thread();
        let injector = thread.begin(Arc::default());
        injector.relay(1, event(KIND_TOUCH, PHASE_BEGAN, 1), PICTURE, false);
        assert!(thread.wait_idle(Duration::from_secs(5)));
        out.take();
        *out.blocked.lock() = Some(InputBlocked::NoPermission);
        // The client even leaves meanwhile, which can't be posted either.
        injector.relay(1, event(KIND_TOUCH, PHASE_ENDED, 2), PICTURE, false);
        drop(injector);
        assert!(thread.wait_idle(Duration::from_secs(5)));
        assert!(out.take().is_empty(), "macOS would drop them");
        *out.blocked.lock() = None;
        thread.recheck();
        soon("released once allowed", || ups(&out.posted.lock()) == 1);
        // Once.
        thread.recheck();
        assert!(thread.wait_idle(Duration::from_secs(5)));
        assert!(matches!(
            out.take()[..],
            [MacEvent::MouseUp {
                button: Button::Left,
                ..
            }]
        ));
    }

    #[test]
    fn the_session_end_and_quitting_release_everything() {
        for quit in [false, true] {
            let (thread, out) = thread();
            let injector = thread.begin(Arc::default());
            injector.relay(1, event(KIND_TOUCH, PHASE_BEGAN, 1), PICTURE, false);
            injector.relay(1, event(KIND_KEY, PHASE_BEGAN, 2), PICTURE, false);
            injector.relay(1, event(KIND_PENCIL, PHASE_BEGAN, 3), PICTURE, false);
            if quit {
                assert!(thread.finish(Duration::from_secs(5)));
            } else {
                injector.reset();
                assert!(thread.wait_idle(Duration::from_secs(5)));
            }
            assert_eq!(ups(&out.take()), 3, "quit: {quit}");
        }
    }
}
