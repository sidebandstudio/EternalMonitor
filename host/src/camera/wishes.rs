//! Who is asked for a camera, and whose camera runs.
//!
//! A program begins to take pictures: that is a wish, with a number. Every
//! connected device that can be a camera is told, and asks the person in front
//! of it. The first one that says yes is the camera, and the others stop
//! asking. The wish ends when the program lets go. It is that program's alone:
//! another one is a new wish.
//!
//! A camera that stopped stays off for this wish, unless the person starts it
//! again on that device or asks again here. When the connection of a running
//! camera drops, the wish begins anew: every device asks again, also the one
//! that said yes. One that said no or stopped isn't asked twice.

use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher, RandomState};

use eternal_wire::camera::feed::SIZES;
use eternal_wire::camera::wire::{Doing, Side, State, Wanted};

/// A device's connection, as whoever carries the messages numbers it.
pub type Device = u64;

/// What the app shows about the camera.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Status {
    /// No program wants it.
    #[default]
    Idle,
    /// A program wants it, and no device that could be it is connected.
    NoDevice,
    /// The question is on the devices.
    Asking,
    /// Every device said not now, or the camera was stopped.
    Off,
    /// The last device left can't: its settings don't let the app.
    NotAllowed { device: String },
    /// The last device left won't: the person switched its camera off in the
    /// app.
    SwitchedOff { device: String },
    /// The camera of this device was on, and no picture came.
    NoPicture { device: String },
    /// Runs on this device.
    On { device: String, side: Side },
}

#[derive(Debug, Default)]
pub struct Wishes {
    devices: BTreeMap<Device, Known>,
    /// The size the program takes, while there is one.
    program: Option<usize>,
    /// What it calls itself, if that is known.
    name: Option<String>,
    /// The number of the newest wish.
    wish: u32,
    whom: Whom,
}

#[derive(Debug)]
struct Known {
    name: String,
    /// Its answer to this wish.
    answer: Option<State>,
}

/// Whom the wish is for.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Whom {
    /// Whoever says yes first.
    #[default]
    Everybody,
    /// The camera, or the device whose camera was stopped there.
    Only(Device),
    /// Nobody: the person stopped the camera here.
    Nobody,
}

impl Wishes {
    /// The numbers begin anywhere, so that a device tells the wishes of this
    /// run of the app from those of the last.
    pub fn new() -> Self {
        Self {
            wish: RandomState::new().build_hasher().finish() as u32,
            ..Self::default()
        }
    }

    /// A program begins to take pictures of this size.
    pub fn program_came(&mut self, name: Option<String>, size: usize) {
        self.begin();
        (self.name, self.program) = (name, Some(size));
    }

    /// The program takes this size now, or with `None` it let go. True when
    /// the devices need to hear of it.
    pub fn program_takes(&mut self, size: Option<usize>) -> bool {
        std::mem::replace(&mut self.program, size) != size
    }

    /// What the program calls itself, while there is one and that is known.
    pub fn program(&self) -> Option<&str> {
        self.name.as_deref().filter(|_| self.program.is_some())
    }

    /// The size the program takes, while there is one.
    pub fn size(&self) -> Option<usize> {
        self.program
    }

    /// Asks every device anew.
    pub fn begin(&mut self) {
        // 0 says that nothing is wanted.
        self.wish = self.wish.wrapping_add(1).max(1);
        self.whom = Whom::Everybody;
        for device in self.devices.values_mut() {
            device.answer = None;
        }
    }

    /// The person stopped the camera on this PC.
    pub fn stop(&mut self) {
        self.whom = Whom::Nobody;
    }

    /// No picture came from the camera. It is off, until the person wants to
    /// be asked again.
    pub fn gave_no_picture(&mut self) {
        let Whom::Only(device) = self.whom else {
            return;
        };
        let answer = self
            .devices
            .get_mut(&device)
            .and_then(|d| d.answer.as_mut());
        if let Some(answer) = answer {
            answer.doing = Doing::NoPicture;
        }
        self.whom = Whom::Nobody;
    }

    pub fn came(&mut self, device: Device, name: String) {
        self.devices.insert(device, Known { name, answer: None });
    }

    /// True when it was the camera.
    pub fn left(&mut self, device: Device) -> bool {
        let was_camera = self.camera().is_some_and(|(camera, _)| camera == device);
        self.devices.remove(&device);
        if was_camera {
            self.begin();
        } else if self.whom == Whom::Only(device) {
            // Stopped there: the others may have it, and it isn't asked twice.
            self.whom = Whom::Everybody;
        }
        was_camera
    }

    /// A device says what its camera does. True when the others need to hear
    /// something new.
    pub fn answered(&mut self, device: Device, state: State) -> bool {
        let asked = self.program.is_some() && state.wish == self.wish && self.may_answer(device);
        let Some(known) = self.devices.get_mut(&device).filter(|_| asked) else {
            return false;
        };
        let was_on = known.answer.is_some_and(|a| a.doing == Doing::On);
        known.answer = Some(state);
        let first_yes = state.doing == Doing::On && self.whom == Whom::Everybody;
        if first_yes {
            self.whom = Whom::Only(device);
        }
        first_yes || was_on != (state.doing == Doing::On)
    }

    fn may_answer(&self, device: Device) -> bool {
        match self.whom {
            Whom::Everybody => true,
            Whom::Only(one) => one == device,
            Whom::Nobody => false,
        }
    }

    /// What to tell this device now.
    pub fn wanted(&self, device: Device) -> Wanted {
        match self.program.filter(|_| self.may_answer(device)) {
            Some(size) => Wanted {
                wish: self.wish,
                height: SIZES[size].height as u16,
                program: self.name.clone(),
            },
            None => Wanted::default(),
        }
    }

    /// The device whose pictures count, and the first epoch of them.
    pub fn camera(&self) -> Option<(Device, u32)> {
        self.program?;
        let Whom::Only(device) = self.whom else {
            return None;
        };
        let answer = self.devices.get(&device)?.answer?;
        (answer.doing == Doing::On).then_some((device, answer.epoch))
    }

    pub fn devices(&self) -> impl Iterator<Item = Device> + '_ {
        self.devices.keys().copied()
    }

    pub fn status(&self) -> Status {
        if self.program.is_none() {
            return Status::Idle;
        }
        if self.devices.is_empty() {
            return Status::NoDevice;
        }
        let gave_none = |known: &&Known| {
            known
                .answer
                .is_some_and(|answer| answer.doing == Doing::NoPicture)
        };
        if let Some(known) = self.devices.values().find(gave_none) {
            return Status::NoPicture {
                device: known.name.clone(),
            };
        }
        if self.whom == Whom::Nobody {
            return Status::Off;
        }
        let asked: Vec<_> = self
            .devices
            .iter()
            .filter(|(device, _)| self.may_answer(**device))
            .map(|(_, known)| known)
            .collect();
        let doing = |known: &Known| known.answer.map(|a| a.doing);
        if let Some((known, answer)) = asked.iter().find_map(|known| {
            let answer = known.answer.filter(|a| a.doing == Doing::On)?;
            Some((known, answer))
        }) {
            return Status::On {
                device: known.name.clone(),
                side: answer.side,
            };
        }
        if asked
            .iter()
            .any(|known| matches!(doing(known), None | Some(Doing::Asking)))
        {
            return Status::Asking;
        }
        let named = |what| {
            let known = asked.iter().find(|known| doing(known) == Some(what));
            known.map(|known| known.name.clone())
        };
        if let Some(device) = named(Doing::NotAllowed) {
            return Status::NotAllowed { device };
        }
        // One that said not now may still be asked again.
        let all = |what| asked.iter().all(|known| doing(known) == Some(what));
        match named(Doing::SwitchedOff).filter(|_| all(Doing::SwitchedOff)) {
            Some(device) => Status::SwitchedOff { device },
            None => Status::Off,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IPAD: Device = 1;
    const PHONE: Device = 2;

    fn with_both() -> Wishes {
        let mut wishes = Wishes::default();
        wishes.came(IPAD, "iPad".into());
        wishes.came(PHONE, "iPhone".into());
        wishes.program_came(Some("Video Call".into()), 1);
        wishes
    }

    fn state(wishes: &Wishes, doing: Doing) -> State {
        State {
            wish: wishes.wish,
            doing,
            side: Side::Front,
            epoch: 5,
        }
    }

    fn on(device: &str) -> Status {
        Status::On {
            device: device.into(),
            side: Side::Front,
        }
    }

    #[test]
    fn nothing_is_asked_until_a_program_takes_pictures() {
        let mut wishes = with_both();
        assert_eq!(wishes.status(), Status::Asking);
        let wanted = wishes.wanted(IPAD);
        assert_eq!(wanted.height, 720);
        assert_eq!(wanted.program.as_deref(), Some("Video Call"));
        assert_eq!(wishes.camera(), None);

        assert!(wishes.program_takes(None));
        assert_eq!(wishes.program(), None);
        assert_eq!(wishes.status(), Status::Idle);
        assert_eq!(wishes.wanted(IPAD).wish, 0);
        let late = state(&wishes, Doing::On);
        assert!(!wishes.answered(IPAD, late), "a yes that came too late");
        assert_eq!(wishes.camera(), None);
    }

    #[test]
    fn the_first_yes_wins_and_the_other_stops_asking() {
        let mut wishes = with_both();
        let yes = state(&wishes, Doing::On);
        assert!(wishes.answered(PHONE, yes));
        assert_eq!(wishes.camera(), Some((PHONE, 5)));
        assert_eq!(wishes.status(), on("iPhone"));
        assert_eq!(wishes.wanted(IPAD).wish, 0);
        assert!(!wishes.answered(IPAD, yes));
        assert_eq!(wishes.camera(), Some((PHONE, 5)));
    }

    #[test]
    fn another_size_goes_on_with_the_same_camera() {
        let mut wishes = with_both();
        let yes = state(&wishes, Doing::On);
        wishes.answered(PHONE, yes);
        assert!(wishes.program_takes(Some(0)));
        assert_eq!(wishes.wanted(PHONE).height, 1080);
        assert_eq!(wishes.wanted(PHONE).wish, yes.wish);
        assert_eq!(wishes.camera(), Some((PHONE, 5)));
    }

    #[test]
    fn stopped_on_the_device_only_that_device_may_start_again() {
        let mut wishes = with_both();
        let yes = state(&wishes, Doing::On);
        wishes.answered(PHONE, yes);
        let stopped = state(&wishes, Doing::Off);
        assert!(wishes.answered(PHONE, stopped));
        assert_eq!(wishes.camera(), None);
        assert_eq!(wishes.status(), Status::Off);
        assert_eq!(wishes.wanted(IPAD).wish, 0, "the iPad doesn't ask now");
        assert_eq!(wishes.wanted(PHONE).wish, yes.wish);
        assert!(wishes.answered(PHONE, yes));
        assert_eq!(wishes.camera(), Some((PHONE, 5)));
    }

    #[test]
    fn stopped_here_nobody_starts_until_asked_again() {
        let mut wishes = with_both();
        let yes = state(&wishes, Doing::On);
        wishes.answered(IPAD, yes);
        wishes.stop();
        assert_eq!(wishes.camera(), None);
        assert_eq!(wishes.status(), Status::Off);
        assert_eq!(wishes.wanted(IPAD).wish, 0);
        assert!(!wishes.answered(IPAD, yes));

        wishes.begin();
        assert_ne!(wishes.wanted(IPAD).wish, yes.wish);
        assert_eq!(wishes.status(), Status::Asking);
        assert!(!wishes.answered(IPAD, yes), "the yes was for before");
    }

    #[test]
    fn a_lost_connection_asks_again() {
        let mut wishes = with_both();
        let yes = state(&wishes, Doing::On);
        wishes.answered(IPAD, yes);
        assert!(!wishes.left(PHONE));
        assert_eq!(wishes.camera(), Some((IPAD, 5)));
        assert!(wishes.left(IPAD));
        assert_eq!(wishes.status(), Status::NoDevice);
        wishes.came(IPAD, "iPad".into());
        assert_eq!(wishes.camera(), None);
        assert_eq!(wishes.status(), Status::Asking);
        assert_ne!(wishes.wanted(IPAD).wish, yes.wish);
    }

    #[test]
    fn a_device_that_stopped_and_left_leaves_the_wish_to_the_others() {
        let mut wishes = with_both();
        let yes = state(&wishes, Doing::On);
        wishes.answered(PHONE, yes);
        let stopped = state(&wishes, Doing::Off);
        wishes.answered(PHONE, stopped);
        assert!(!wishes.left(PHONE));
        assert_eq!(wishes.status(), Status::Asking);
        assert_eq!(wishes.wanted(IPAD).wish, yes.wish);
        // It knows the wish when it comes back.
        wishes.came(PHONE, "iPhone".into());
        assert_eq!(wishes.wanted(PHONE).wish, yes.wish);
    }

    #[test]
    fn a_new_call_asks_again() {
        let mut wishes = with_both();
        let no = state(&wishes, Doing::NotNow);
        wishes.answered(IPAD, no);
        assert_eq!(wishes.status(), Status::Asking);
        wishes.answered(PHONE, no);
        assert_eq!(wishes.status(), Status::Off);
        wishes.program_takes(None);
        wishes.program_came(None, 2);
        assert_eq!(wishes.status(), Status::Asking);
        assert_ne!(wishes.wanted(IPAD).wish, no.wish);
    }

    #[test]
    fn a_camera_without_a_picture_is_off_and_named() {
        // The device noticed it, or this PC did.
        for here in [false, true] {
            let mut wishes = with_both();
            let yes = state(&wishes, Doing::On);
            wishes.answered(PHONE, yes);
            if here {
                wishes.gave_no_picture();
                assert_eq!(wishes.wanted(PHONE).wish, 0, "its camera stops");
            } else {
                let none = state(&wishes, Doing::NoPicture);
                assert!(wishes.answered(PHONE, none));
            }
            assert_eq!(wishes.camera(), None);
            let device = "iPhone".into();
            assert_eq!(wishes.status(), Status::NoPicture { device });
            wishes.begin();
            assert_eq!(wishes.status(), Status::Asking);
        }
    }

    #[test]
    fn a_device_that_may_not_use_its_camera_is_named() {
        let mut wishes = with_both();
        let (no, never) = (
            state(&wishes, Doing::NotNow),
            state(&wishes, Doing::NotAllowed),
        );
        wishes.answered(IPAD, never);
        assert_eq!(wishes.status(), Status::Asking);
        wishes.answered(PHONE, no);
        let device = "iPad".into();
        assert_eq!(wishes.status(), Status::NotAllowed { device });
    }

    #[test]
    fn a_device_whose_camera_is_switched_off_is_named_when_there_is_no_other() {
        let mut wishes = with_both();
        let off = state(&wishes, Doing::SwitchedOff);
        wishes.answered(IPAD, off);
        assert_eq!(wishes.status(), Status::Asking);
        wishes.answered(PHONE, state(&wishes, Doing::NotNow));
        assert_eq!(wishes.status(), Status::Off);
        wishes.left(PHONE);
        let device = "iPad".into();
        assert_eq!(wishes.status(), Status::SwitchedOff { device });
        // Switched on there, the question comes.
        wishes.answered(IPAD, state(&wishes, Doing::Asking));
        assert_eq!(wishes.status(), Status::Asking);
    }
}
