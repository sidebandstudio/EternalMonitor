//! An X server can offer direct multi-touch even without a physical touch
//! display. Only expose it to the iPad after XInput sees the device. On
//! Wayland every touch stays inside the granted RemoteDesktop session.

use super::{Action, Axis, Ev, Remote, Result, Target};
use crate::input::{
    desktop_pixel_to_abs,
    touch::{Taken, TouchApi, TouchContact, TouchDevice, TouchPhase},
    VirtualScreen,
};
use eternal_wire::v2::control::MAX_FINGERS_DOWN;
use evdev::{
    uinput::VirtualDevice, AbsInfo, AttributeSet, EventType, KeyCode, PropType, UinputAbsSetup,
};
use std::{
    sync::Weak,
    time::{Duration, Instant},
};
use x11rb::{protocol::xinput, rust_connection::RustConnection};

enum Device {
    Portal(Weak<Remote>),
    X11(Box<VirtualDevice>, VirtualScreen),
}

#[derive(Default)]
struct Slots {
    points: [Option<(i32, i32)>; MAX_FINGERS_DOWN],
    next_id: u16,
}

pub(super) struct Contacts {
    device: Device,
    slots: Slots,
}

impl Contacts {
    pub fn open(target: &Target, canvas: Option<(u32, u32)>) -> Option<TouchDevice<Self>> {
        let device = match (target, canvas) {
            (Target::Portal(remote), _) if remote.upgrade()?.touch => {
                Device::Portal(remote.clone())
            }
            (Target::X11(c, _), Some((width, height))) if width > 0 && height > 0 => {
                let device = match touchscreen(c) {
                    Ok(device) => device,
                    Err(error) => {
                        tracing::debug!(%error, "No X11 touchscreen, using mouse input");
                        return None;
                    }
                };
                Device::X11(
                    Box::new(device),
                    VirtualScreen {
                        left: 0,
                        top: 0,
                        width,
                        height,
                    },
                )
            }
            _ => return None,
        };
        Some(TouchDevice::new(Self {
            device,
            slots: Slots::default(),
        }))
    }

    fn send(&mut self, contacts: &[TouchContact]) -> Result<()> {
        match &mut self.device {
            Device::Portal(remote) => {
                let target = Target::Portal(remote.clone());
                for contact in contacts {
                    let held = &mut self.slots.points[usize::from(contact.slot)];
                    let new = contact.phase != TouchPhase::Up;
                    let point = new.then_some((contact.x, contact.y));
                    if point == *held {
                        continue;
                    }
                    let info = point.map(|(x, y)| (x, y, held.is_none()));
                    target.send(Action::Touch(contact.slot, info))?;
                    *held = point;
                }
            }
            Device::X11(device, canvas) => {
                let events = self.slots.frame(contacts, *canvas);
                if !events.is_empty() {
                    device.emit(&events)?;
                }
            }
        }
        Ok(())
    }
}

impl TouchApi for Contacts {
    type Handle = ();
    type Error = std::convert::Infallible;

    fn create(&mut self) -> std::result::Result<(), Self::Error> {
        Ok(())
    }

    fn destroy(&mut self, _: ()) {
        let releases = self
            .slots
            .points
            .iter()
            .enumerate()
            .filter_map(|(slot, point)| {
                point.map(|(x, y)| TouchContact {
                    slot: slot as u8,
                    phase: TouchPhase::Up,
                    x,
                    y,
                    radius: 0,
                })
            })
            .collect::<Vec<_>>();
        if let Err(error) = self.send(&releases) {
            tracing::debug!(%error, "Could not lift the remaining fingers");
        }
    }

    fn inject(&mut self, _: (), contacts: &[TouchContact]) -> Taken {
        match self.send(contacts) {
            Ok(()) => Taken::Yes,
            Err(error) => {
                tracing::debug!(%error, "Desktop declined a touch frame");
                self.destroy(());
                Taken::No
            }
        }
    }
}

impl Slots {
    // Linux multi-touch protocol B. A slot lasts until lift. Reusing it
    // starts a new tracking ID, including for consecutive taps in one place.
    fn frame(&mut self, contacts: &[TouchContact], canvas: VirtualScreen) -> Vec<Ev> {
        let mut events = Vec::new();
        let abs = |axis: Axis, value| Ev::new(EventType::ABSOLUTE.0, axis.0, value);
        for c in contacts {
            let held = &mut self.points[usize::from(c.slot)];
            let point = (c.phase != TouchPhase::Up).then_some((c.x, c.y));
            if point == *held {
                continue;
            }
            events.push(abs(Axis::ABS_MT_SLOT, c.slot.into()));
            if let Some((x, y)) = point {
                if held.is_none() {
                    events.push(abs(Axis::ABS_MT_TRACKING_ID, self.next_id.into()));
                    self.next_id = self.next_id.wrapping_add(1);
                }
                let (x, y) = desktop_pixel_to_abs(x, y, canvas);
                events.push(abs(Axis::ABS_MT_POSITION_X, x.into()));
                events.push(abs(Axis::ABS_MT_POSITION_Y, y.into()));
            } else {
                events.push(abs(Axis::ABS_MT_TRACKING_ID, -1));
            }
            *held = point;
        }
        if !events.is_empty() {
            let first = self.points.iter().flatten().next();
            // Single-touch clients use the first remaining contact. The
            // kernel requires BTN_TOUCH to lead the synchronization frame.
            events.insert(
                0,
                Ev::new(
                    EventType::KEY.0,
                    KeyCode::BTN_TOUCH.0,
                    i32::from(first.is_some()),
                ),
            );
            if let Some(&(x, y)) = first {
                let (x, y) = desktop_pixel_to_abs(x, y, canvas);
                events.push(abs(Axis::ABS_X, x.into()));
                events.push(abs(Axis::ABS_Y, y.into()));
            }
        }
        events
    }
}

fn touchscreen(c: &RustConnection) -> Result<VirtualDevice> {
    let display = std::env::var("DISPLAY").unwrap_or_default();
    if !display.starts_with(':') && !display.starts_with("unix:") {
        return Err("X11 is not local".into());
    }
    let version = xinput::xi_query_version(c, 2, 2)?.reply()?;
    if (version.major_version, version.minor_version) < (2, 2) {
        return Err("XInput 2.2 is required".into());
    }
    let name = format!("EternalMonitor Touchscreen {}", std::process::id());
    let mut build = VirtualDevice::builder()?
        .name(&name)
        .with_properties(&AttributeSet::from_iter([PropType::DIRECT]))?
        .with_keys(&AttributeSet::from_iter([KeyCode::BTN_TOUCH]))?;
    for (axis, max) in [
        (Axis::ABS_X, 65535),
        (Axis::ABS_Y, 65535),
        (Axis::ABS_MT_POSITION_X, 65535),
        (Axis::ABS_MT_POSITION_Y, 65535),
        (Axis::ABS_MT_SLOT, MAX_FINGERS_DOWN as i32 - 1),
        (Axis::ABS_MT_TRACKING_ID, 65535),
    ] {
        build = build
            .with_absolute_axis(&UinputAbsSetup::new(axis, AbsInfo::new(0, 0, max, 0, 0, 0)))?;
    }
    let device = build.build()?;
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let reply = xinput::xi_query_device(c, 0u16)?.reply()?;
        if reply.infos.iter().any(|d| {
            d.enabled
                && d.name == name.as_bytes()
                && d.classes.iter().any(|class| {
                    matches!(&class.data,
                xinput::DeviceClassData::Touch(t) if t.mode == xinput::TouchMode::DIRECT)
                })
        }) {
            return Ok(device);
        }
        if Instant::now() >= deadline {
            return Err("The X server did not add a direct touch device".into());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CANVAS: VirtualScreen = VirtualScreen {
        left: 0,
        top: 0,
        width: 3640,
        height: 1240,
    };
    fn at(slot: u8, phase: TouchPhase, x: i32) -> TouchContact {
        TouchContact {
            slot,
            phase,
            x,
            y: 1239,
            radius: 0,
        }
    }
    fn ids(events: &[Ev]) -> Vec<i32> {
        events
            .iter()
            .filter(|e| {
                e.event_type() == EventType::ABSOLUTE && e.code() == Axis::ABS_MT_TRACKING_ID.0
            })
            .map(Ev::value)
            .collect()
    }

    #[test]
    fn direct_touch_reuses_slots_without_reusing_a_contact_or_dropping_the_other_finger() {
        use TouchPhase::{Down, Move, Up};
        let mut slots = Slots::default();
        let both = slots.frame(&[at(0, Down, 1280), at(1, Down, 3639)], CANVAS);
        assert_eq!(ids(&both), [0, 1]);
        assert_eq!((both[0].code(), both[0].value()), (KeyCode::BTN_TOUCH.0, 1));
        let xs = both
            .iter()
            .filter(|e| e.code() == Axis::ABS_MT_POSITION_X.0)
            .map(|e| e.value() * 3640 / 65536)
            .collect::<Vec<_>>();
        assert_eq!(xs, [1280, 3639]);
        assert!(slots
            .frame(&[at(0, Move, 1280), at(1, Move, 3639)], CANVAS)
            .is_empty());
        let raised = slots.frame(&[at(0, Up, 1280), at(1, Move, 2849)], CANVAS);
        assert_eq!(ids(&raised), [-1]);
        assert_eq!(raised[0].value(), 1);
        assert_eq!(
            ids(&slots.frame(&[at(1, Move, 2849), at(0, Down, 1280)], CANVAS)),
            [2]
        );
        let all = slots.frame(&[at(0, Up, 1280), at(1, Up, 2849)], CANVAS);
        assert_eq!(ids(&all), [-1, -1]);
        assert_eq!(all[0].value(), 0);
        assert!(slots.points.iter().all(Option::is_none));
    }
}
