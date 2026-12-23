//! Who is asked for a camera, and whose camera runs.
//!
//! A program begins to take pictures: that is a wish, with a number. Every
//! connected device that can be a camera is told, and asks the person in front
//! of it. The first one that says yes is the camera, and the others stop
//! asking. The wish ends when the program lets go. It is that program's alone:
//! another one is a new wish.
//!
//! Programs can also share a camera, and Windows then gives all of them the
//! same pictures. So while one takes them that has no yes, none sees the
//! camera. It gets a question of its own, on the device whose camera runs. A
//! no holds as long as that program stays.
//!
//! A camera that stopped stays off for this wish, unless the person starts it
//! again on that device or asks again here. When the connection of a running
//! camera drops, the wish begins anew: every device asks again, also the one
//! that said yes. One that said no or stopped isn't asked twice.

use std::collections::BTreeMap;
use std::hash::{BuildHasher, Hasher, RandomState};

use eternal_wire::camera::feed::SIZES;
use eternal_wire::camera::wire::{self, Doing, Side, State, Wanted};

use super::Program;

/// A device, as whoever carries the messages numbers it: the same in each of
/// its connections.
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
    /// The size the programs take, while there is a wish.
    size: Option<usize>,
    /// Those that may see the camera of this wish: the one it began with, and
    /// others the person let in since.
    programs: Vec<Program>,
    /// One that takes pictures along with them, and may not see it.
    other: Option<Other>,
    wish: u32,
    /// The highest number so far, of a wish or of a question about another
    /// program.
    newest: u32,
    whom: Whom,
}

/// A program without a yes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Other {
    pub program: Program,
    /// The person said not now. Until then the question is on the device.
    pub is_refused: bool,
    question: u32,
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
            newest: RandomState::new().build_hasher().finish() as u32,
            ..Self::default()
        }
    }

    /// These programs take pictures of this size now. `is_steady` says which of
    /// them did for a while: nobody is asked for the others. True when the
    /// devices need to hear something new.
    pub fn taken(
        &mut self,
        size: usize,
        programs: &[Program],
        is_steady: impl Fn(&Program) -> bool,
    ) -> bool {
        // A question that was open when the camera went off gets no yes.
        if let (None, Some(other)) = (self.camera(), &mut self.other) {
            other.is_refused = true;
        }
        let ours = programs.iter().find(|program| self.is_let_in(program));
        let resized = ours.is_some() && self.size.replace(size) != Some(size);
        // One at a time, and the one already asked about first.
        let is_other = |program: &&Program| {
            let other = self.other.as_ref();
            other.is_some_and(|other| other.program.id == program.id)
        };
        let mut others = programs.iter().filter(|program| !self.is_let_in(program));
        let known = others.clone().find(is_other);
        let Some(program) = known.or_else(|| others.find(|program| is_steady(program))) else {
            return resized;
        };
        let was_asked = known.is_some();
        let is_refused = was_asked && self.other.as_ref().is_some_and(|other| other.is_refused);
        match ours.cloned() {
            _ if is_refused => return resized,
            // What it opened goes on with this one.
            None if is_steady(program) => self.program_came(program.clone(), size),
            Some(_) if self.camera().is_some() && !was_asked => {
                self.other = Some(Other {
                    program: program.clone(),
                    is_refused: false,
                    question: self.next_number(),
                });
            }
            // The one that got a no stays, and leaves the wish to this one.
            Some(ours) if self.status() == Status::Off => {
                self.program_came(program.clone(), size);
                self.other = Some(Other {
                    program: ours,
                    is_refused: true,
                    question: self.next_number(),
                });
            }
            _ => return resized,
        }
        true
    }

    /// A program is a new wish.
    fn program_came(&mut self, program: Program, size: usize) {
        (self.programs, self.size) = (vec![program], Some(size));
        self.other = None;
        self.begin();
    }

    /// Only the programs for which `stays` is true are still there. True when
    /// the devices need to hear something new.
    pub fn keep(&mut self, stays: impl Fn(&Program) -> bool) -> bool {
        let other = self.other.take_if(|other| !stays(&other.program));
        let before = self.programs.len();
        self.programs.retain(stays);
        let is_gone = self.programs.len() != before;
        if self.programs.is_empty() && is_gone {
            match self.other.take() {
                // It still waits, with its no.
                Some(other) => {
                    self.programs.push(other.program);
                    self.begin();
                    self.stop();
                }
                None => self.size = None,
            }
        }
        other.is_some() || is_gone
    }

    /// No program can take pictures any more.
    pub fn end(&mut self) {
        (self.size, self.other) = (None, None);
        self.programs.clear();
    }

    /// Whether this program may see the camera of this wish.
    pub fn is_let_in(&self, program: &Program) -> bool {
        self.programs.iter().any(|ours| ours.id == program.id)
    }

    /// The program that wants the camera.
    pub fn program(&self) -> Option<&Program> {
        self.programs.first()
    }

    /// The one that keeps the others from seeing it.
    pub fn other(&self) -> Option<&Other> {
        self.other.as_ref().filter(|_| self.camera().is_some())
    }

    /// The size the programs take, while there is a wish.
    pub fn size(&self) -> Option<usize> {
        self.size
    }

    /// The person wants to be asked again, about every program.
    pub fn ask_again(&mut self) {
        self.other = None;
        self.begin();
    }

    /// Asks every device anew. The question names one program, so the others
    /// need their own again.
    fn begin(&mut self) {
        self.wish = self.next_number();
        self.whom = Whom::Everybody;
        self.programs.truncate(1);
        self.other.take_if(|other| !other.is_refused);
        for device in self.devices.values_mut() {
            device.answer = None;
        }
    }

    fn next_number(&mut self) -> u32 {
        // 0 says that there is none.
        self.newest = self.newest.wrapping_add(1).max(1);
        self.newest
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
        let asked = self.size.is_some() && state.wish == self.wish && self.may_answer(device);
        let Some(known) = self.devices.get_mut(&device).filter(|_| asked) else {
            return false;
        };
        let was_on = known.answer.is_some_and(|a| a.doing == Doing::On);
        known.answer = Some(state);
        let first_yes = state.doing == Doing::On && self.whom == Whom::Everybody;
        if first_yes {
            self.whom = Whom::Only(device);
        } else if state.doing == Doing::SwitchedOff && self.whom == Whom::Only(device) {
            // As good as gone: the others may have it.
            self.begin();
            return true;
        }
        let answered = state.other.is_some_and(|other| self.answered_other(other));
        answered || first_yes || was_on != (state.doing == Doing::On)
    }

    /// The person answered about another program. True when that is new.
    fn answered_other(&mut self, (question, may_see): (u32, bool)) -> bool {
        let is_on = self.camera().is_some();
        let asked = |other: &mut Other| is_on && !other.is_refused && other.question == question;
        let Some(mut other) = self.other.take_if(asked) else {
            return false;
        };
        if may_see {
            self.programs.push(other.program);
        } else {
            other.is_refused = true;
            self.other = Some(other);
        }
        true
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
        match self.size.filter(|_| self.may_answer(device)) {
            Some(size) => Wanted {
                wish: self.wish,
                height: SIZES[size].height as u16,
                program: self.program().and_then(|program| program.name.clone()),
                other: self.other().map(|other| wire::Other {
                    question: other.question,
                    is_refused: other.is_refused,
                    program: other.program.name.clone(),
                }),
            },
            None => Wanted::default(),
        }
    }

    /// The device whose pictures count, and the first epoch of them.
    pub fn camera(&self) -> Option<(Device, u32)> {
        self.size?;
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
        if self.size.is_none() {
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
        assert!(takes(&mut wishes, 1, &["Video Call"]));
        wishes
    }

    fn program(name: &str) -> Program {
        Program {
            id: name.into(),
            name: Some(name.into()),
            file: None,
        }
    }

    /// These programs have been taking pictures for a while, and nobody else.
    fn takes(wishes: &mut Wishes, size: usize, names: &[&str]) -> bool {
        let programs: Vec<_> = names.iter().map(|name| program(name)).collect();
        let changed = wishes.taken(size, &programs, |_| true);
        wishes.keep(|program| programs.contains(program)) | changed
    }

    fn state(wishes: &Wishes, doing: Doing) -> State {
        State {
            wish: wishes.wish,
            doing,
            side: Side::Front,
            epoch: 5,
            other: None,
        }
    }

    /// The camera goes on, with this answer about the other program.
    fn answers(wishes: &mut Wishes, device: Device, may_see: bool) -> bool {
        let question = wishes.wanted(device).other.expect("a question").question;
        let state = State {
            other: Some((question, may_see)),
            ..state(wishes, Doing::On)
        };
        wishes.answered(device, state)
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

        assert!(takes(&mut wishes, 1, &[]));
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
        assert!(takes(&mut wishes, 0, &["Video Call"]));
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

        wishes.ask_again();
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
        takes(&mut wishes, 1, &[]);
        takes(&mut wishes, 2, &["Video Call"]);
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
            wishes.ask_again();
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

    /// Then the camera is as good as gone.
    #[test]
    fn a_camera_switched_off_in_a_call_leaves_the_wish_to_the_others() {
        let mut wishes = with_both();
        let yes = state(&wishes, Doing::On);
        wishes.answered(IPAD, yes);
        assert!(wishes.answered(IPAD, state(&wishes, Doing::SwitchedOff)));
        assert_ne!(wishes.wanted(PHONE).wish, 0);
        wishes.answered(IPAD, state(&wishes, Doing::SwitchedOff));
        assert_eq!(wishes.status(), Status::Asking);
        wishes.answered(PHONE, state(&wishes, Doing::On));
        assert_eq!(wishes.status(), on("iPhone"));
    }

    /// The first program's yes is not the other's, and the camera runs on
    /// while the person is asked about it.
    #[test]
    fn a_program_that_joins_has_a_question_of_its_own() {
        for may_see in [true, false] {
            let mut wishes = with_both();
            // Nothing runs that it could join.
            assert!(!takes(&mut wishes, 1, &["Video Call", "Another"]));
            let yes = state(&wishes, Doing::On);
            wishes.answered(IPAD, yes);
            assert!(takes(&mut wishes, 1, &["Video Call", "Another"]));
            let wanted = wishes.wanted(IPAD);
            assert_eq!(wanted.wish, yes.wish);
            assert_eq!(wanted.program.as_deref(), Some("Video Call"));
            let other = wanted.other.unwrap();
            assert_eq!(other.program.as_deref(), Some("Another"));
            assert_eq!(wishes.wanted(PHONE), Wanted::default());
            assert!(!wishes.is_let_in(&program("Another")));

            let early = State {
                other: Some((other.question.wrapping_sub(1), true)),
                ..yes
            };
            assert!(!wishes.answered(IPAD, early), "to another question");
            assert!(answers(&mut wishes, IPAD, may_see));
            assert_eq!(wishes.is_let_in(&program("Another")), may_see);
            assert_eq!(wishes.other().is_some(), !may_see);
            assert_eq!(wishes.camera(), Some((IPAD, 5)));
            // Nobody is asked again.
            assert!(!takes(&mut wishes, 1, &["Video Call", "Another"]));
            let other = wishes.wanted(IPAD).other;
            assert_eq!(other.is_some(), !may_see);
            assert!(other.is_none_or(|other| other.is_refused));

            // Gone, and there again.
            assert!(takes(&mut wishes, 1, &["Video Call"]));
            assert_eq!(wishes.other(), None);
            assert_eq!(wishes.camera(), Some((IPAD, 5)));
            assert!(takes(&mut wishes, 1, &["Video Call", "Another"]));
            assert!(wishes.wanted(IPAD).other.is_some());
        }
    }

    #[test]
    fn the_one_that_joined_goes_on_with_the_answer_it_got() {
        for may_see in [true, false] {
            let mut wishes = with_both();
            let yes = state(&wishes, Doing::On);
            wishes.answered(IPAD, yes);
            takes(&mut wishes, 1, &["Video Call", "Another"]);
            answers(&mut wishes, IPAD, may_see);
            assert!(takes(&mut wishes, 1, &["Another"]));
            assert_eq!(wishes.program(), Some(&program("Another")));
            assert_eq!(wishes.camera().is_some(), may_see);
            if !may_see {
                assert_eq!(wishes.status(), Status::Off);
                assert_eq!(wishes.wanted(IPAD).wish, 0);
                wishes.ask_again();
                let wanted = wishes.wanted(IPAD);
                assert_eq!(wanted.program.as_deref(), Some("Another"));
            }
        }
    }

    /// Stop is for all of them.
    #[test]
    fn after_stop_nobody_asks_about_the_one_that_joined() {
        let both = ["Video Call", "Another"];
        for here in [true, false] {
            let mut wishes = with_both();
            wishes.answered(IPAD, state(&wishes, Doing::On));
            takes(&mut wishes, 1, &both);
            if here {
                wishes.stop();
            } else {
                wishes.answered(IPAD, state(&wishes, Doing::Off));
            }
            assert!(!takes(&mut wishes, 1, &both));
            assert_eq!(wishes.status(), Status::Off);

            wishes.ask_again();
            let wanted = wishes.wanted(IPAD);
            assert_eq!(wanted.program.as_deref(), Some("Video Call"));
            wishes.answered(IPAD, state(&wishes, Doing::On));
            assert!(takes(&mut wishes, 1, &both));
            assert!(wishes.wanted(IPAD).other.is_some());
        }
    }

    /// The person said no to the first one. That isn't an answer to the next,
    /// and holds while the first one stays.
    #[test]
    fn a_no_to_one_is_no_answer_to_the_next() {
        let both = ["Video Call", "Another"];
        let mut wishes = with_both();
        let no = state(&wishes, Doing::NotNow);
        wishes.answered(IPAD, no);
        wishes.answered(PHONE, no);
        assert!(takes(&mut wishes, 1, &both));
        let wanted = wishes.wanted(IPAD);
        assert_eq!(wanted.program.as_deref(), Some("Another"));
        assert_ne!(wanted.wish, no.wish);
        wishes.answered(IPAD, state(&wishes, Doing::On));
        assert!(!takes(&mut wishes, 1, &both));
        let other = wishes.wanted(IPAD).other.unwrap();
        assert_eq!(other.program.as_deref(), Some("Video Call"));
        assert!(other.is_refused && other.question > 0);
    }

    /// Each yes names what it is for.
    #[test]
    fn a_lost_connection_forgets_a_yes_but_no_no() {
        for may_see in [true, false] {
            let both = ["Video Call", "Another"];
            let mut wishes = with_both();
            wishes.answered(IPAD, state(&wishes, Doing::On));
            takes(&mut wishes, 1, &both);
            answers(&mut wishes, IPAD, may_see);
            wishes.left(IPAD);
            wishes.answered(PHONE, state(&wishes, Doing::On));
            assert!(!wishes.is_let_in(&program("Another")));
            assert_eq!(takes(&mut wishes, 1, &both), may_see);
            let other = wishes.wanted(PHONE).other.unwrap();
            assert_eq!(other.is_refused, !may_see);
        }
    }
}
