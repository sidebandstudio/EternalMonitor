//! An input-only session needs a desktop rectangle but never a duplication
//! handle. Keep display enumeration off the input path, including on hotplug.
use std::time::{Duration, Instant};

use eternal_wire::v2::control::InputEvent;
use tokio::sync::mpsc;

use crate::capture;
#[cfg(any(windows, test))]
use crate::capture::OutputInfo;
use crate::control::{CaptureTarget, SharedControl};
use crate::input::{
    monitors, CaptureGeometry, Injector, Monitors, KIND_HOVER, KIND_MOUSE_ABS, KIND_PENCIL,
    PHASE_BEGAN, PHASE_CANCELLED, PHASE_ENDED, PHASE_MOVED,
};

const REFRESH: Duration = Duration::from_secs(1);
/// How often the watcher looks for a reason to list the displays sooner.
const LOOK: Duration = Duration::from_millis(50);

pub(super) struct Reading {
    at: Instant,
    target: CaptureTarget,
    /// The monitors just before the listing: it holds only while they stay.
    monitors: Monitors,
    geometry: Option<CaptureGeometry>,
}

pub(super) fn observe(shared: &SharedControl) -> std::io::Result<mpsc::Receiver<Reading>> {
    let (tx, rx) = mpsc::channel(1);
    if shared.tablet_mode {
        let shared = shared.clone();
        std::thread::Builder::new()
            .name("tablet-display".into())
            .spawn(move || {
                while !tx.is_closed() {
                    let at = Instant::now();
                    let target = shared.tablet_target.lock().clone();
                    let monitors = monitors();
                    let reading = Reading {
                        at,
                        geometry: current(&shared, &target),
                        target: target.clone(),
                        monitors: monitors.clone(),
                    };
                    if tx.blocking_send(reading).is_err() {
                        break;
                    }
                    while at.elapsed() < REFRESH
                        && *shared.tablet_target.lock() == target
                        && crate::input::monitors() == monitors
                    {
                        std::thread::sleep(LOOK);
                    }
                }
            })?;
    }
    Ok(rx)
}

fn current(shared: &SharedControl, target: &CaptureTarget) -> Option<CaptureGeometry> {
    #[cfg(windows)]
    if !capture::synthetic_requested() {
        let outputs = capture::listing::outputs(shared);
        return map(&outputs, target, shared.vdd_output.lock().as_deref());
    }
    // The simulator's normal synthetic desktop, without producing frames.
    let _ = shared;
    let (width, height) = capture::synthetic::synthetic_size();
    (*target == CaptureTarget::PrimaryAuto).then_some(CaptureGeometry {
        left: 0,
        top: 0,
        width,
        height,
    })
}

/// A missing monitor must never redirect a stroke onto another screen.
#[cfg(any(windows, test))]
fn map(
    outputs: &[OutputInfo],
    target: &CaptureTarget,
    managed: Option<&str>,
) -> Option<CaptureGeometry> {
    let output = outputs.iter().find(|o| {
        o.width > 0
            && o.height > 0
            && Some(o.device_name.as_str()) != managed
            && match target {
                CaptureTarget::PrimaryAuto => o.is_primary,
                CaptureTarget::Output(name) => o.device_name == *name,
                CaptureTarget::VirtualExtended => false,
            }
    })?;
    Some(CaptureGeometry {
        left: output.left,
        top: output.top,
        width: output.width,
        height: output.height,
    })
}

/// Called on the transport thread, in order with pen events. A slow or
/// wedged display driver must not leave a stale target or a held contact.
/// `now` is asked for each event: where an unplugged monitor was, Windows
/// would press on the edge of one that is left.
pub(super) fn apply(
    last: Option<&Reading>,
    now: &Monitors,
    shared: &SharedControl,
    input: &Injector,
    gate: &mut Gate,
) -> Option<CaptureGeometry> {
    let geometry = last
        .filter(|reading| {
            reading.at.elapsed() < REFRESH * 3
                && reading.monitors == *now
                && reading.target == *shared.tablet_target.lock()
        })
        .and_then(|r| r.geometry);
    let mut mapped = shared.capture_geometry.lock();
    if *mapped != geometry {
        *mapped = geometry;
        drop(mapped);
        gate.remapped();
        input.reset();
        tracing::info!(?geometry, "Graphics tablet mapping changed");
    }
    geometry
}

/// What the transport does with one input event of a tablet session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pass {
    Drop,
    Relay,
    /// An earlier contact's lift never came: release what the PC holds, then
    /// relay this event.
    AfterRelease,
}

/// A tablet draws and points, and nothing else. Wi-Fi can lose or reorder a
/// contact's edges, and a lift that is lost or overtaken would leave the
/// button down with no picture on the iPad to show it, so events only move
/// forward here. A contact that began on one display never goes on to
/// another: the iPad has to lift first.
#[derive(Debug, Default)]
pub(super) struct Gate {
    session: Option<u32>,
    /// The newest event taken, and whether it had a contact on the pad.
    newest: Option<u32>,
    contact: bool,
    pressed: Option<u32>,
    /// The newest event that says the pad is untouched: a lift or a hover.
    lifted: Option<u32>,
    /// The newest event when the mapping changed under a contact.
    fence: Option<u32>,
}

impl Gate {
    pub(super) fn pass(&mut self, session: u32, event: &InputEvent) -> Pass {
        if self.session != Some(session) {
            *self = Self {
                session: Some(session),
                ..Self::default()
            };
        }
        let id = event.event_id;
        // Wrapping order, as the iPad's counter wraps.
        let after = |other: Option<u32>| {
            other.is_none_or(|other| id != other && id.wrapping_sub(other) <= u32::MAX / 2)
        };
        let newest = after(self.newest);
        let touching = match event.kind {
            KIND_HOVER if event.phase == PHASE_MOVED => false,
            // Only the left button: a finger or a tip has no other.
            KIND_MOUSE_ABS if event.buttons == 1 => true,
            KIND_PENCIL => event.input_ver == 1 || event.buttons & 1 != 0,
            _ => return Pass::Drop,
        };
        let pass = match (event.phase, touching) {
            (PHASE_BEGAN, true) => {
                if !after(self.pressed) || !after(self.lifted) || !after(self.fence) {
                    return Pass::Drop;
                }
                self.pressed = Some(id);
                self.fence = None;
                // Its own moves may have overtaken it.
                self.release_first(newest)
            }
            (PHASE_MOVED, true) => {
                if !newest {
                    return Pass::Drop;
                }
                if self.fence.is_some() {
                    Pass::Drop
                } else {
                    Pass::Relay
                }
            }
            (PHASE_ENDED | PHASE_CANCELLED, true) => {
                if !after(self.pressed) || !after(self.lifted) || !after(self.fence) {
                    return Pass::Drop;
                }
                self.lifted = Some(id);
                // The fence already released it.
                if self.fence.take().is_some() {
                    Pass::Drop
                } else {
                    Pass::Relay
                }
            }
            // Hovering, or a Pencil that left hover range.
            (PHASE_MOVED | PHASE_ENDED | PHASE_CANCELLED, false) => {
                if !newest {
                    return Pass::Drop;
                }
                self.lifted = Some(id);
                self.fence = None;
                self.release_first(true)
            }
            _ => return Pass::Drop,
        };
        if newest {
            self.newest = Some(id);
            self.contact = touching && event.phase <= PHASE_MOVED;
        }
        pass
    }

    fn release_first(&self, newest: bool) -> Pass {
        if newest && self.contact {
            Pass::AfterRelease
        } else {
            Pass::Relay
        }
    }

    /// The pad maps elsewhere now, or nowhere.
    fn remapped(&mut self) {
        if self.contact {
            self.fence = self.newest;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::norm_to_output_pixel;

    fn output(name: &str, left: i32) -> OutputInfo {
        OutputInfo {
            adapter_index: 0,
            output_index: 0,
            device_name: name.into(),
            width: 1920,
            height: 1080,
            left,
            top: 0,
            is_primary: left == 0,
            adapter_name: String::new(),
            adapter_id: (0, 1),
        }
    }

    fn reading(target: CaptureTarget, left: i32) -> Reading {
        Reading {
            at: Instant::now(),
            monitors: Monitors(vec![(1, [left, 0, left + 1920, 1080])]),
            geometry: map(&[output("main", 0), output("left", left)], &target, None),
            target,
        }
    }

    #[test]
    fn a_reading_ends_with_its_target_its_monitors_or_its_age() {
        let shared = SharedControl::new(9876, 15_000_000);
        // Where Mirror streams from has no say in where the tablet maps.
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        let input = crate::input::InputThread::default().begin(Default::default());
        let mut gate = Gate::default();
        let mut last = reading(CaptureTarget::PrimaryAuto, -1920);
        let on = last.monitors.clone();
        let mut mapped = |last: &Reading, now: &Monitors| {
            let geometry = apply(Some(last), now, &shared, &input, &mut gate);
            assert_eq!(*shared.capture_geometry.lock(), geometry);
            geometry.is_some()
        };
        assert!(mapped(&last, &on));
        // Unplugged, moved, or swapped for another at the same place.
        for now in [
            Monitors::default(),
            Monitors(vec![(1, [0, 0, 1920, 1080])]),
            Monitors(vec![(2, on.0[0].1)]),
        ] {
            assert!(!mapped(&last, &now));
            assert!(mapped(&last, &on));
        }
        *shared.tablet_target.lock() = CaptureTarget::Output("left".into());
        assert!(!mapped(&last, &on));
        *shared.tablet_target.lock() = CaptureTarget::PrimaryAuto;
        last.at -= REFRESH * 3;
        assert!(!mapped(&last, &on));
    }

    fn event(event_id: u32, kind: u8, phase: u8, buttons: u8) -> InputEvent {
        InputEvent {
            input_ver: if kind == KIND_PENCIL { 2 } else { 1 },
            kind,
            phase,
            buttons,
            event_id,
            x_norm: 0,
            y_norm: 0,
            pressure_x1000: 0,
            scroll_dx: 0,
            scroll_dy: 0,
            keycode: 0,
            modifiers: 0,
            client_time_us: 0,
            tilt_x: 0,
            tilt_y: 0,
        }
    }

    /// A finger or tip: `phase` of a contact.
    fn touch(kind: u8, id: u32, phase: u8) -> InputEvent {
        event(id, kind, phase, 1)
    }

    #[test]
    fn a_tablet_takes_only_pointing_and_drawing() {
        use crate::input::{KIND_KEY, KIND_SCROLL, KIND_TEXT, KIND_TOUCH};
        let mut gate = Gate::default();
        for (id, kind) in (1..).zip([KIND_KEY, KIND_TEXT, KIND_SCROLL, KIND_TOUCH, 7, 255]) {
            for phase in PHASE_BEGAN..=PHASE_CANCELLED {
                assert_eq!(
                    gate.pass(1, &event(id, kind, phase, 1)),
                    Pass::Drop,
                    "{kind}"
                );
            }
        }
        for buttons in [0, 2, 3, 4] {
            let press = event(10, KIND_MOUSE_ABS, PHASE_BEGAN, buttons);
            assert_eq!(gate.pass(1, &press), Pass::Drop, "{buttons}");
        }
        for (id, kind) in [(11, KIND_MOUSE_ABS), (13, KIND_PENCIL)] {
            assert_eq!(gate.pass(1, &touch(kind, id, PHASE_BEGAN)), Pass::Relay);
            assert_eq!(gate.pass(1, &touch(kind, id + 1, PHASE_ENDED)), Pass::Relay);
        }
        assert_eq!(
            gate.pass(1, &event(15, KIND_HOVER, PHASE_MOVED, 0)),
            Pass::Relay
        );
    }

    /// Whether the PC holds the button after `events`, applied as the input
    /// thread would.
    fn held_after(gate: &mut Gate, events: &[InputEvent]) -> bool {
        let mut held = false;
        for event in events {
            match gate.pass(1, event) {
                Pass::Drop => continue,
                Pass::AfterRelease => held = false,
                Pass::Relay => {}
            }
            match event.phase {
                PHASE_BEGAN => held = true,
                PHASE_ENDED | PHASE_CANCELLED => held = false,
                _ => {}
            }
        }
        held
    }

    fn orders(events: &[InputEvent]) -> Vec<Vec<InputEvent>> {
        if events.is_empty() {
            return vec![Vec::new()];
        }
        (0..events.len())
            .flat_map(|first| {
                let mut rest = events.to_vec();
                let event = rest.remove(first);
                orders(&rest).into_iter().map(move |mut order| {
                    order.insert(0, event);
                    order
                })
            })
            .collect()
    }

    #[test]
    fn no_loss_or_reordering_leaves_the_button_down() {
        for kind in [KIND_MOUSE_ABS, KIND_PENCIL] {
            // A tap that moved, each edge sent twice as the iPad does.
            let sent = [
                touch(kind, 1, PHASE_BEGAN),
                touch(kind, 1, PHASE_BEGAN),
                touch(kind, 2, PHASE_MOVED),
                touch(kind, 3, PHASE_ENDED),
                touch(kind, 3, PHASE_ENDED),
            ];
            for kept in 0..1u32 << sent.len() {
                let arrived: Vec<_> = (0..sent.len())
                    .filter(|i| kept & (1 << i) != 0)
                    .map(|i| sent[i])
                    .collect();
                let lifted = arrived.iter().any(|event| event.phase == PHASE_ENDED);
                for order in orders(&arrived) {
                    let mut gate = Gate::default();
                    let held = held_after(&mut gate, &order);
                    assert!(!(lifted && held), "{order:?}");
                    // Moving without clicking says so with every sample.
                    let hover = event(4, KIND_HOVER, PHASE_MOVED, 0);
                    let still = held && gate.pass(1, &hover) != Pass::AfterRelease;
                    assert!(!still, "{order:?}");
                }
            }
        }
    }

    #[test]
    fn a_lost_lift_ends_at_the_next_press_and_old_moves_never_rewind() {
        let mut gate = Gate::default();
        let kind = KIND_MOUSE_ABS;
        assert_eq!(
            gate.pass(1, &touch(kind, u32::MAX, PHASE_BEGAN)),
            Pass::Relay
        );
        assert_eq!(gate.pass(1, &touch(kind, 1, PHASE_MOVED)), Pass::Relay);
        assert_eq!(
            gate.pass(1, &touch(kind, 0, PHASE_MOVED)),
            Pass::Drop,
            "older"
        );
        assert_eq!(
            gate.pass(1, &touch(kind, 1, PHASE_MOVED)),
            Pass::Drop,
            "again"
        );
        // The lift, 2, is lost.
        assert_eq!(
            gate.pass(1, &touch(kind, 3, PHASE_BEGAN)),
            Pass::AfterRelease
        );
        assert_eq!(
            gate.pass(1, &touch(kind, 2, PHASE_ENDED)),
            Pass::Drop,
            "late"
        );
        assert_eq!(gate.pass(1, &touch(kind, 4, PHASE_ENDED)), Pass::Relay);
        let hover = |id| event(id, KIND_HOVER, PHASE_MOVED, 0);
        assert_eq!(gate.pass(1, &hover(6)), Pass::Relay);
        assert_eq!(gate.pass(1, &hover(5)), Pass::Drop, "older");
        // Another session counts from the start.
        assert_eq!(gate.pass(2, &touch(kind, 1, PHASE_BEGAN)), Pass::Relay);
    }

    #[test]
    fn a_contact_never_goes_on_to_another_display() {
        for kind in [KIND_MOUSE_ABS, KIND_PENCIL] {
            let mut gate = Gate::default();
            assert_eq!(gate.pass(1, &touch(kind, 1, PHASE_BEGAN)), Pass::Relay);
            assert_eq!(gate.pass(1, &touch(kind, 2, PHASE_MOVED)), Pass::Relay);
            gate.remapped();
            // The same finger or tip, still down, and its repeated press.
            assert_eq!(gate.pass(1, &touch(kind, 3, PHASE_MOVED)), Pass::Drop);
            assert_eq!(gate.pass(1, &touch(kind, 1, PHASE_BEGAN)), Pass::Drop);
            gate.remapped();
            assert_eq!(gate.pass(1, &touch(kind, 4, PHASE_MOVED)), Pass::Drop);
            assert_eq!(gate.pass(1, &touch(kind, 5, PHASE_ENDED)), Pass::Drop);
            assert_eq!(gate.pass(1, &touch(kind, 6, PHASE_BEGAN)), Pass::Relay);
            assert_eq!(gate.pass(1, &touch(kind, 7, PHASE_ENDED)), Pass::Relay);
            // An untouched pad has nothing to wait for.
            gate.remapped();
            assert_eq!(gate.pass(1, &touch(kind, 9, PHASE_MOVED)), Pass::Relay);
        }
    }

    #[test]
    fn named_display_maps_both_corners_and_never_falls_back() {
        let outputs = [output("left", -1920), output("main", 0)];
        let selected = CaptureTarget::Output("left".into());
        let rect = map(&outputs, &selected, None).unwrap();
        assert_eq!(norm_to_output_pixel(0, 0, rect), (-1920, 0));
        assert_eq!(norm_to_output_pixel(u16::MAX, u16::MAX, rect), (-1, 1079));
        assert_eq!(
            map(&outputs, &CaptureTarget::PrimaryAuto, None)
                .unwrap()
                .left,
            0
        );
        assert_eq!(map(&outputs[1..], &selected, None), None);
        assert_eq!(map(&outputs, &selected, Some("left")), None);
        assert_eq!(map(&outputs, &CaptureTarget::VirtualExtended, None), None);
    }
}
