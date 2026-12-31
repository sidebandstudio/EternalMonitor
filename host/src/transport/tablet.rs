//! An input-only session needs a desktop rectangle but never a duplication
//! handle. Keep display enumeration off the input path, including on hotplug.
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eternal_wire::v2::control::InputEvent;
use tokio::sync::mpsc;

use crate::capture;
#[cfg(any(windows, target_os = "linux", test))]
use crate::capture::OutputInfo;
use crate::control::{CaptureTarget, SharedControl};
use crate::input::{
    monitors, CaptureGeometry, Injector, Monitors, KIND_HOVER, KIND_MOUSE_ABS, KIND_PENCIL,
    PHASE_BEGAN, PHASE_CANCELLED, PHASE_MOVED,
};

const REFRESH: Duration = Duration::from_secs(1);
/// How often the watcher looks for a reason to list the displays sooner.
const LOOK: Duration = Duration::from_millis(50);

pub(super) struct Reading {
    at: Instant,
    target: CaptureTarget,
    /// The monitors just before the listing: it holds only while they stay.
    pub(super) monitors: Arc<Monitors>,
    geometry: Option<CaptureGeometry>,
}

#[cfg(all(test, not(windows)))]
impl Reading {
    /// The display of `shared`, among the monitors there are now.
    pub(super) fn here(shared: &SharedControl, geometry: CaptureGeometry) -> Self {
        Self {
            at: Instant::now(),
            target: shared.tablet_target.lock().clone(),
            monitors: Arc::new(monitors()),
            geometry: Some(geometry),
        }
    }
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
                    let monitors = Arc::new(monitors());
                    let reading = Reading {
                        at,
                        geometry: current(&shared, &target),
                        target: target.clone(),
                        monitors: Arc::clone(&monitors),
                    };
                    if tx.blocking_send(reading).is_err() {
                        break;
                    }
                    while at.elapsed() < REFRESH
                        && *shared.tablet_target.lock() == target
                        && crate::input::monitors() == *monitors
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
    #[cfg(target_os = "linux")]
    if let Some(host) = &shared.linux {
        if !host.input.tablet_allowed() {
            return None;
        }
        if capture::linux::wayland() {
            // No screen capture grant is needed for drawing tablet mode.
            // On KDE and GNOME the desktop exposes logical monitor bounds.
            let outputs = capture::listing::outputs(shared);
            host.input.tablet_canvas(capture::linux::canvas(&outputs));
            if !outputs.is_empty() || *target != CaptureTarget::PrimaryAuto {
                return map(&outputs, target, None);
            }
            // Other compositors map the whole normalized tablet themselves.
            return Some(CaptureGeometry {
                left: 0,
                top: 0,
                width: 65536,
                height: 65536,
            });
        }
        return map(&capture::listing::outputs(shared), target, None);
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
#[cfg(any(windows, target_os = "linux", test))]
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
) -> Option<CaptureGeometry> {
    let geometry = last
        .filter(|reading| {
            reading.at.elapsed() < REFRESH * 3
                && *reading.monitors == *now
                && reading.target == *shared.tablet_target.lock()
        })
        .and_then(|r| r.geometry);
    let mut mapped = shared.capture_geometry.lock();
    if *mapped != geometry {
        // Even for the same display again, a contact from before must lift.
        // No mapping counts too, so the iPad can tell which news is older.
        shared.tablet_mapping.fetch_add(1, Ordering::SeqCst);
        *mapped = geometry;
        drop(mapped);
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
    /// Release what the PC holds, and nothing more.
    Release,
    /// An earlier contact's lift never came: release it, then relay this.
    AfterRelease,
}

/// A tablet draws and points, and nothing else. Every event names the
/// mapping its contact began on and which contact it belongs to (see
/// [`InputEvent`]), so a stroke can't go on to another display, and an edge
/// that Wi-Fi loses, repeats or reorders can't hold the button down.
#[derive(Debug, Default)]
pub(super) struct Gate {
    session: Option<u32>,
    newest: Option<u32>,
    /// The contact on the pad, and whether its press was taken. Forgotten
    /// once it ends: its number comes round again.
    contact: Option<u8>,
    pressed: bool,
}

impl Gate {
    pub(super) fn pass(&mut self, session: u32, mapping: u32, event: &InputEvent) -> Pass {
        if event.keycode != mapping as u16 {
            return Pass::Drop;
        }
        if self.session != Some(session) {
            *self = Self {
                session: Some(session),
                ..Self::default()
            };
        }
        let touch = match (event.kind, event.phase) {
            (KIND_HOVER, PHASE_MOVED | PHASE_CANCELLED) => false,
            // The left button of a finger or a tip, or the middle one, which
            // a squeeze of the Pencil holds.
            (KIND_MOUSE_ABS, PHASE_BEGAN..=PHASE_CANCELLED) if matches!(event.buttons, 1 | 4) => {
                true
            }
            (KIND_PENCIL, PHASE_BEGAN..=PHASE_CANCELLED)
                if event.input_ver == 1 || event.buttons & 1 != 0 =>
            {
                true
            }
            // Hovering, or leaving hover range.
            (KIND_PENCIL, PHASE_MOVED..=PHASE_CANCELLED) => false,
            _ => return Pass::Drop,
        };
        // Wrapping order, as the iPad's counter wraps.
        let newest = self.newest.is_none_or(|newest| {
            let ahead = event.event_id.wrapping_sub(newest);
            ahead != 0 && ahead <= u32::MAX / 2
        });
        if newest {
            self.newest = Some(event.event_id);
        }
        if !touch {
            if !newest {
                return Pass::Drop;
            }
            let held = self.contact.take().is_some();
            let resting = event.kind == KIND_HOVER && event.phase == PHASE_CANCELLED;
            return match (resting, held) {
                (true, true) => Pass::Release,
                (true, false) => Pass::Drop,
                (false, true) => Pass::AfterRelease,
                (false, false) => Pass::Relay,
            };
        }
        let lifts = event.phase > PHASE_MOVED;
        if self.contact != Some(event.modifiers) {
            // What is left of an earlier contact, or the first of a new one.
            if !newest {
                return Pass::Drop;
            }
            let held = self.contact.take().is_some();
            self.contact = (!lifts).then_some(event.modifiers);
            self.pressed = event.phase == PHASE_BEGAN;
            return match (lifts, held) {
                (true, true) => Pass::Release,
                (true, false) => Pass::Drop,
                (false, true) => Pass::AfterRelease,
                (false, false) => Pass::Relay,
            };
        }
        let relay = match event.phase {
            // Its own moves may have overtaken it.
            PHASE_BEGAN => !std::mem::replace(&mut self.pressed, true),
            PHASE_MOVED => newest,
            _ => {
                self.contact = None;
                true
            }
        };
        if relay {
            Pass::Relay
        } else {
            Pass::Drop
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::norm_to_output_pixel;
    use crate::input::PHASE_ENDED;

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
            monitors: Arc::new(Monitors(vec![(1, [left, 0, left + 1920, 1080])])),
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
        let mut last = reading(CaptureTarget::PrimaryAuto, -1920);
        let on = (*last.monitors).clone();
        let number = || shared.tablet_mapping.load(Ordering::SeqCst);
        let mapped = |last: &Reading, now: &Monitors| {
            let geometry = apply(Some(last), now, &shared, &input);
            assert_eq!(*shared.capture_geometry.lock(), geometry);
            geometry.is_some()
        };
        assert!(mapped(&last, &on));
        assert!(mapped(&last, &on));
        assert_eq!(number(), 1, "the same mapping keeps its number");
        // Unplugged, moved, or swapped for another at the same place.
        for (now, next) in [
            Monitors::default(),
            Monitors(vec![(1, [0, 0, 1920, 1080])]),
            Monitors(vec![(2, on.0[0].1)]),
        ]
        .into_iter()
        .zip([3, 5, 7])
        {
            assert!(!mapped(&last, &now));
            assert!(mapped(&last, &on));
            assert_eq!(number(), next, "back, it is another mapping");
        }
        *shared.tablet_target.lock() = CaptureTarget::Output("left".into());
        assert!(!mapped(&last, &on));
        *shared.tablet_target.lock() = CaptureTarget::PrimaryAuto;
        last.at -= REFRESH * 3;
        assert!(!mapped(&last, &on));
    }

    /// The mapping every event below names, past the 16 bits it carries.
    const MAPPING: u32 = 0x5_0003;

    fn event(event_id: u32, kind: u8, phase: u8, buttons: u8, contact: u8) -> InputEvent {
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
            keycode: MAPPING as u16,
            modifiers: contact,
            client_time_us: 0,
            tilt_x: 0,
            tilt_y: 0,
        }
    }

    /// The button or tip of `contact`.
    fn touch(kind: u8, contact: u8, id: u32, phase: u8) -> InputEvent {
        event(id, kind, phase, 1, contact)
    }

    fn hover(id: u32) -> InputEvent {
        event(id, KIND_HOVER, PHASE_MOVED, 0, 0)
    }

    fn resting(id: u32) -> InputEvent {
        event(id, KIND_HOVER, PHASE_CANCELLED, 0, 0)
    }

    #[test]
    fn a_tablet_takes_only_pointing_and_drawing() {
        use crate::input::{KIND_KEY, KIND_SCROLL, KIND_TEXT, KIND_TOUCH};
        let mut gate = Gate::default();
        for (id, kind) in (1..).zip([KIND_KEY, KIND_TEXT, KIND_SCROLL, KIND_TOUCH, 7, 255]) {
            for phase in PHASE_BEGAN..=PHASE_CANCELLED + 1 {
                let other = event(id, kind, phase, 1, 1);
                assert_eq!(gate.pass(1, MAPPING, &other), Pass::Drop, "{kind}");
            }
        }
        for buttons in [0, 2, 3, 5, 6, 7] {
            let press = event(10, KIND_MOUSE_ABS, PHASE_BEGAN, buttons, 1);
            assert_eq!(gate.pass(1, MAPPING, &press), Pass::Drop, "{buttons}");
        }
        for (contact, kind) in [(1, KIND_MOUSE_ABS), (2, KIND_PENCIL)] {
            let id = u32::from(contact) * 10;
            for (id, phase) in (id..).zip(PHASE_BEGAN..=PHASE_ENDED) {
                let part = touch(kind, contact, id, phase);
                assert_eq!(gate.pass(1, MAPPING, &part), Pass::Relay);
            }
        }
        // A squeeze holds the middle button.
        for (id, phase) in (24..).zip(PHASE_BEGAN..=PHASE_ENDED) {
            let part = event(id, KIND_MOUSE_ABS, phase, 4, 3);
            assert_eq!(gate.pass(1, MAPPING, &part), Pass::Relay);
        }
        // A Pencil over the pad, then out of range.
        for (id, phase) in [(30, PHASE_MOVED), (31, PHASE_ENDED)] {
            let near = event(id, KIND_PENCIL, phase, 0, 0);
            assert_eq!(gate.pass(1, MAPPING, &near), Pass::Relay);
        }
        assert_eq!(gate.pass(1, MAPPING, &hover(32)), Pass::Relay);
        assert_eq!(
            gate.pass(1, MAPPING, &resting(33)),
            Pass::Drop,
            "nothing held"
        );
    }

    /// Which contact the PC holds down after `events`, applied as the input
    /// thread would: a pen's lost press recovers at its first move.
    fn held_after(gate: &mut Gate, events: &[InputEvent]) -> Option<u8> {
        let mut held = None;
        for event in events {
            let pass = gate.pass(1, MAPPING, event);
            if matches!(pass, Pass::Release | Pass::AfterRelease) {
                held = None;
            }
            if matches!(pass, Pass::Drop | Pass::Release) {
                continue;
            }
            let touching = event.buttons != 0;
            match event.phase {
                PHASE_BEGAN => held = Some(event.modifiers),
                PHASE_MOVED if touching && event.kind == KIND_PENCIL => {
                    assert!(held.is_none_or(|held| held == event.modifiers));
                    held = Some(event.modifiers);
                }
                PHASE_MOVED if touching => {
                    assert!(held.is_none_or(|held| held == event.modifiers));
                }
                _ => held = None,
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

    /// Two strokes, any of whose events are lost, repeated or late, in every
    /// order: the PC never carries one stroke into the other, holds nothing
    /// after the second lifts, and holds nothing once the iPad says it rests.
    #[test]
    fn no_loss_or_reordering_holds_or_joins_strokes() {
        for kind in [KIND_MOUSE_ABS, KIND_PENCIL] {
            let sent = [
                touch(kind, 1, 1, PHASE_BEGAN),
                touch(kind, 1, 2, PHASE_MOVED),
                touch(kind, 1, 3, PHASE_ENDED),
                touch(kind, 1, 3, PHASE_ENDED),
                touch(kind, 2, 4, PHASE_BEGAN),
                touch(kind, 2, 5, PHASE_MOVED),
                touch(kind, 2, 6, PHASE_ENDED),
            ];
            for kept in 0..1u32 << sent.len() {
                let arrived: Vec<_> = (0..sent.len())
                    .filter(|i| kept & (1 << i) != 0)
                    .map(|i| sent[i])
                    .collect();
                let last_lifted = arrived.last().is_some_and(|last| last.event_id == 6);
                for order in orders(&arrived) {
                    let mut gate = Gate::default();
                    let held = held_after(&mut gate, &order);
                    assert!(!(last_lifted && held.is_some()), "{order:?}");
                    let rests = gate.pass(1, MAPPING, &resting(7));
                    let released = rests == Pass::Release;
                    assert!(held.is_none() || released, "{order:?}");
                    assert!(matches!(rests, Pass::Release | Pass::Drop));
                }
            }
        }
    }

    #[test]
    fn events_only_move_forward() {
        let mut gate = Gate::default();
        let kind = KIND_MOUSE_ABS;
        let mut pass = |session, event| gate.pass(session, MAPPING, &event);
        // Across the counter's wrap.
        assert_eq!(pass(1, touch(kind, 1, u32::MAX, PHASE_BEGAN)), Pass::Relay);
        assert_eq!(pass(1, touch(kind, 1, 1, PHASE_MOVED)), Pass::Relay);
        assert_eq!(pass(1, touch(kind, 1, 0, PHASE_MOVED)), Pass::Drop, "older");
        assert_eq!(pass(1, touch(kind, 1, 1, PHASE_MOVED)), Pass::Drop, "again");
        // Its lift, 2, is lost: the next stroke, or a hover, ends it.
        assert_eq!(pass(1, touch(kind, 2, 3, PHASE_BEGAN)), Pass::AfterRelease);
        assert_eq!(pass(1, touch(kind, 1, 2, PHASE_ENDED)), Pass::Drop, "late");
        assert_eq!(pass(1, hover(5)), Pass::AfterRelease);
        assert_eq!(pass(1, touch(kind, 2, 4, PHASE_ENDED)), Pass::Drop, "late");
        assert_eq!(pass(1, hover(7)), Pass::Relay);
        assert_eq!(pass(1, hover(6)), Pass::Drop, "older");
        // However long the pad only hovers, the next tap still counts.
        for step in 1..=3u32 {
            assert_eq!(pass(1, hover(7 + step * (u32::MAX / 4))), Pass::Relay);
        }
        let id = 8 + 3 * (u32::MAX / 4);
        assert_eq!(pass(1, touch(kind, 3, id, PHASE_BEGAN)), Pass::Relay);
        // Another session counts from the start.
        assert_eq!(pass(2, touch(kind, 3, 1, PHASE_BEGAN)), Pass::Relay);
    }

    /// The Pencil is a pen, the middle mouse button while it is squeezed, and
    /// a pen again: whatever Wi-Fi loses of the button's end, the next stroke,
    /// the next hover or the pad at rest lets go of it.
    #[test]
    fn a_squeeze_never_leaves_the_middle_button_held() {
        let middle = |id, phase| event(id, KIND_MOUSE_ABS, phase, 4, 2);
        let nexts = [
            (touch(KIND_PENCIL, 3, 9, PHASE_BEGAN), Pass::AfterRelease),
            (event(9, KIND_PENCIL, PHASE_MOVED, 0, 0), Pass::AfterRelease),
            (resting(9), Pass::Release),
        ];
        for (next, after) in nexts {
            for lost in [false, true] {
                let mut gate = Gate::default();
                let mut pass = |event| gate.pass(1, MAPPING, &event);
                assert_eq!(pass(touch(KIND_PENCIL, 1, 1, PHASE_BEGAN)), Pass::Relay);
                assert_eq!(pass(touch(KIND_PENCIL, 1, 2, PHASE_ENDED)), Pass::Relay);
                assert_eq!(pass(middle(3, PHASE_BEGAN)), Pass::Relay);
                assert_eq!(pass(middle(3, PHASE_BEGAN)), Pass::Drop, "its copy");
                assert_eq!(pass(middle(4, PHASE_MOVED)), Pass::Relay);
                if lost {
                    assert_eq!(pass(next), after);
                    assert_eq!(pass(middle(5, PHASE_ENDED)), Pass::Drop, "late");
                } else {
                    assert_eq!(pass(middle(5, PHASE_ENDED)), Pass::Relay);
                    assert_eq!(pass(middle(5, PHASE_ENDED)), Pass::Drop, "its copy");
                    assert!(!matches!(pass(next), Pass::Release | Pass::AfterRelease));
                }
            }
        }
    }

    /// The iPad numbers contacts in 8 bits, also those that only move the
    /// pointer, which arrive as hovers.
    #[test]
    fn a_contact_number_can_come_round_again() {
        for kind in [KIND_MOUSE_ABS, KIND_PENCIL] {
            let mut gate = Gate::default();
            for id in [1, 11, 21] {
                for (id, phase) in (id..).zip(PHASE_BEGAN..=PHASE_ENDED) {
                    let part = touch(kind, 9, id, phase);
                    assert_eq!(gate.pass(1, MAPPING, &part), Pass::Relay);
                }
                assert_eq!(gate.pass(1, MAPPING, &resting(id + 5)), Pass::Drop);
            }
        }
    }

    #[test]
    fn a_contact_never_goes_on_to_another_mapping() {
        for kind in [KIND_MOUSE_ABS, KIND_PENCIL] {
            // Whether or not this transport saw the contact begin.
            for seen in [false, true] {
                let mut gate = Gate::default();
                if seen {
                    let press = touch(kind, 1, 1, PHASE_BEGAN);
                    assert_eq!(gate.pass(1, MAPPING, &press), Pass::Relay);
                }
                let next = MAPPING + 1;
                for (id, phase) in [(1, PHASE_BEGAN), (2, PHASE_MOVED), (3, PHASE_ENDED)] {
                    let part = touch(kind, 1, id, phase);
                    assert_eq!(gate.pass(1, next, &part), Pass::Drop);
                }
                let mut again = touch(kind, 2, 4, PHASE_BEGAN);
                again.keycode = next as u16;
                assert_ne!(gate.pass(1, next, &again), Pass::Drop);
            }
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
