//! Fingers as a Windows touchscreen's: from how the fingers are to the
//! frames Windows takes.
//!
//! The iPad says again and again how all its fingers are, not what changed
//! (`eternal_wire::v2::control::Fingers`). This keeps what Windows took so
//! far and plans the next frame from the difference, so a lost or repeated
//! message, and a frame Windows wasn't ready for, need nothing of their own.
//!
//! Portable, so tests can play Windows; `windows_touch.rs` makes the calls.
//! Windows wants every finger that is down in every frame, a finger to lift
//! where it last was, and a resting one named again before it expires. It
//! takes every end of a finger in a frame for a lift, and so for a tap, also
//! one marked as cancelled and one that expired. Only the fingers of a device
//! that goes away end without one. So to cancel one finger, the device goes,
//! and with it every other finger; the next touch gets a new one.

use std::time::{Duration, Instant};

use eternal_wire::v2::control::{FingerPhase, Fingers, MAX_FINGERS_DOWN};
use tracing::{info, warn};

use super::{norm_to_output_pixel, CaptureGeometry};
use crate::transport::session::INPUT_LATE;

/// The iPad names resting fingers every 100 ms. After this long without a
/// word they are cancelled: Windows would go on to a press and hold.
const SILENCE: Duration = Duration::from_millis(500);

/// Resting fingers are named to Windows again after this long. Looked at
/// with the pen's refresh, every 50 ms.
const REFRESH: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    Down,
    Move,
    Up,
}

/// One finger in one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchContact {
    /// Which of the device's ten contacts it is.
    pub slot: u8,
    pub phase: TouchPhase,
    /// Desktop pixels.
    pub x: i32,
    pub y: i32,
    /// Half of what the finger covers, in pixels; zero when not known.
    pub radius: i32,
}

/// What Windows did with one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub enum Taken {
    Yes,
    /// Nothing of it: the same frame can go again.
    NotYet,
    /// Refused, and what Windows makes of the fingers it held isn't known.
    No,
}

/// The calls [`TouchDevice`] makes into Windows.
pub trait TouchApi {
    type Handle: Copy + std::fmt::Debug;
    type Error: std::fmt::Display;
    fn create(&mut self) -> Result<Self::Handle, Self::Error>;
    /// Cancels whatever the device still holds.
    fn destroy(&mut self, handle: Self::Handle);
    fn inject(&mut self, handle: Self::Handle, frame: &[TouchContact]) -> Taken;
}

/// A finger as the iPad last said it is.
#[derive(Debug, Clone, Copy)]
struct Wanted {
    contact: u8,
    phase: FingerPhase,
    x: i32,
    y: i32,
    radius: i32,
}

/// A finger that is down for Windows, as it last took it.
#[derive(Debug, Clone, Copy)]
struct Held {
    contact: u8,
    slot: u8,
    x: i32,
    y: i32,
    radius: i32,
}

impl Held {
    fn as_contact(&self, phase: TouchPhase) -> TouchContact {
        TouchContact {
            slot: self.slot,
            phase,
            x: self.x,
            y: self.y,
            radius: self.radius,
        }
    }
}

#[derive(Debug)]
pub struct TouchDevice<A: TouchApi> {
    api: A,
    /// Made with the first finger, and gone with the session: a PC nobody
    /// touches has no touchscreen.
    handle: Option<A::Handle>,
    /// Windows gave no device the last time it was asked.
    refused: bool,
    /// The session the fingers belong to, and its newest message.
    session: Option<(u32, u32)>,
    wanted: Vec<Wanted>,
    held: Vec<Held>,
    /// Touches that are over for Windows while the iPad still names them. A
    /// finger cancelled here must lift before it counts again.
    done: Vec<u8>,
    output: Option<CaptureGeometry>,
    heard: Option<Instant>,
    last_frame: Option<Instant>,
    /// Since when Windows hasn't been ready.
    waiting: Option<Instant>,
}

impl<A: TouchApi> TouchDevice<A> {
    pub fn new(api: A) -> Self {
        Self {
            api,
            handle: None,
            refused: false,
            session: None,
            wanted: Vec::new(),
            held: Vec::new(),
            done: Vec::new(),
            output: None,
            heard: None,
            last_frame: None,
            waiting: None,
        }
    }

    pub fn refused(&self) -> bool {
        self.refused
    }

    /// Whether [`Self::tick`] has something to do.
    pub fn tick_needed(&self) -> bool {
        !self.held.is_empty() || self.waiting.is_some()
    }

    /// How the fingers are now, on the display at `output`. A `late` message
    /// puts nothing down and moves nothing.
    pub fn fingers(
        &mut self,
        session: u32,
        message: &Fingers,
        output: CaptureGeometry,
        late: bool,
        now: Instant,
    ) {
        match self.session {
            Some((id, newest)) if id == session => {
                if message.number.wrapping_sub(newest) as i32 <= 0 {
                    return;
                }
            }
            _ => {
                self.cancel_all();
                self.done.clear();
            }
        }
        self.session = Some((session, message.number));
        self.heard = Some(now);
        self.follow(output);
        self.done
            .retain(|done| message.fingers.iter().any(|f| f.contact == *done));
        self.wanted.clear();
        for finger in &message.fingers {
            let contact = finger.contact;
            if self.done.contains(&contact) {
                continue;
            }
            let held = self.held.iter().find(|held| held.contact == contact);
            let (x, y, radius) = match held {
                Some(held) if late => (held.x, held.y, held.radius),
                None if late || finger.phase == FingerPhase::Cancelled || self.refused => {
                    self.done.push(contact);
                    continue;
                }
                _ => {
                    let (x, y) = norm_to_output_pixel(finger.x_norm, finger.y_norm, output);
                    let radius = u64::from(finger.radius) * u64::from(output.width) / 65_535;
                    (x, y, radius as i32)
                }
            };
            self.wanted.push(Wanted {
                contact,
                phase: finger.phase,
                x,
                y,
                radius,
            });
        }
        self.settle(now);
    }

    /// Tries again what Windows wasn't ready for, names resting fingers
    /// again, and cancels them when the iPad went silent.
    pub fn tick(&mut self, output: Option<CaptureGeometry>, now: Instant) {
        if let Some(output) = output {
            self.follow(output);
        }
        let silent = self
            .heard
            .is_some_and(|heard| now.saturating_duration_since(heard) >= SILENCE);
        if silent && self.tick_needed() {
            self.cancel_all();
        }
        self.settle(now);
        let rested = self
            .last_frame
            .is_none_or(|last| now.saturating_duration_since(last) >= REFRESH);
        if rested && !self.held.is_empty() && self.waiting.is_none() {
            let resting: Vec<_> = self
                .held
                .iter()
                .map(|held| held.as_contact(TouchPhase::Move))
                .collect();
            self.send(&resting, &[], now);
        }
    }

    /// The session ended, or may not touch the PC any more: cancels every
    /// finger and gives the device back. After a refusal it asks Windows
    /// again, so the answer to the next session is right.
    pub fn reset(&mut self) {
        self.close();
        if self.refused {
            self.open();
        }
    }

    /// The display moved or changed its size: Windows cancels its touches,
    /// and where the fingers are means something else now.
    fn follow(&mut self, output: CaptureGeometry) {
        if self.output.replace(output).is_some_and(|old| old != output) {
            self.cancel_all();
        }
    }

    /// Cancels every finger. Those the iPad still names stay out until they
    /// lift.
    fn cancel_all(&mut self) {
        if self.held.is_empty() {
            self.waiting = None;
            self.end_all();
        } else {
            self.close();
        }
    }

    /// Cancels every finger Windows holds if the iPad cancelled one, or no
    /// longer names it. New ones still come down.
    fn cancel_held(&mut self) {
        let goes_on = |held: &Held| {
            let mut wanted = self.wanted.iter();
            wanted.any(|w| w.contact == held.contact && w.phase != FingerPhase::Cancelled)
        };
        if self.held.iter().all(goes_on) {
            return;
        }
        let mut new = std::mem::take(&mut self.wanted);
        new.retain(|w| self.held.iter().all(|held| held.contact != w.contact));
        self.close();
        self.wanted = new;
    }

    fn open(&mut self) {
        match self.api.create() {
            Ok(handle) => {
                self.handle = Some(handle);
                if std::mem::take(&mut self.refused) {
                    info!("Windows touch input is available again");
                }
            }
            Err(error) => {
                if !std::mem::replace(&mut self.refused, true) {
                    warn!(%error, "Windows gave no touch device; fingers use the mouse");
                }
            }
        }
    }

    /// Without its device nothing is down for Windows.
    fn close(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.api.destroy(handle);
        }
        self.waiting = None;
        self.end_all();
    }

    /// Nothing is down for Windows any more, and what is down on the iPad
    /// stays out until it lifts.
    fn end_all(&mut self) {
        let held = self.held.drain(..).map(|held| held.contact);
        let wanted = self.wanted.drain(..).map(|wanted| wanted.contact);
        self.done.extend(held.chain(wanted));
        self.done.sort_unstable();
        self.done.dedup();
    }

    /// Sends frames until Windows has the fingers as the iPad has them.
    fn settle(&mut self, now: Instant) {
        self.cancel_held();
        while let Some((frame, new)) = self.next_frame() {
            if self.handle.is_none() {
                self.open();
            }
            if self.handle.is_none() {
                self.end_all();
                return;
            }
            if !self.send(&frame, &new, now) {
                return;
            }
        }
        self.waiting = None;
    }

    /// Whether Windows took the frame, whose last contacts are `new`.
    fn send(&mut self, frame: &[TouchContact], new: &[u8], now: Instant) -> bool {
        let Some(handle) = self.handle else {
            return false;
        };
        match self.api.inject(handle, frame) {
            Taken::Yes => {
                self.waiting = None;
                self.last_frame = Some(now);
                self.took(frame, new);
                true
            }
            Taken::NotYet => {
                let since = *self.waiting.get_or_insert(now);
                if now.saturating_duration_since(since) > INPUT_LATE {
                    self.close();
                }
                false
            }
            Taken::No => {
                // Without the device what it held is cancelled.
                if self.held.is_empty() {
                    self.waiting = None;
                    self.end_all();
                } else {
                    self.close();
                }
                false
            }
        }
    }

    fn took(&mut self, frame: &[TouchContact], new: &[u8]) {
        let (known, added) = frame.split_at(frame.len() - new.len());
        for contact in known {
            let Some(at) = self.held.iter().position(|h| h.slot == contact.slot) else {
                continue;
            };
            match contact.phase {
                TouchPhase::Up => {
                    self.done.push(self.held.remove(at).contact);
                }
                TouchPhase::Down | TouchPhase::Move => {
                    let held = &mut self.held[at];
                    (held.x, held.y, held.radius) = (contact.x, contact.y, contact.radius);
                }
            }
        }
        for (contact, &name) in added.iter().zip(new) {
            self.held.push(Held {
                contact: name,
                slot: contact.slot,
                x: contact.x,
                y: contact.y,
                radius: contact.radius,
            });
        }
    }

    /// The next frame on the way from what Windows holds to what the iPad
    /// wants, and the touches it puts down, which come last in it. In this
    /// order: fingers reach where they lift from, then lift, then new ones
    /// come down. So a second tap never comes before the first one's end. A
    /// touch that lifted before Windows heard of it still comes down first.
    fn next_frame(&mut self) -> Option<(Vec<TouchContact>, Vec<u8>)> {
        let mut lifts = false;
        let mut lifts_elsewhere = false;
        let mut moves = false;
        let mut frame = Vec::with_capacity(MAX_FINGERS_DOWN);
        for held in &self.held {
            let wanted = self.wanted.iter().find(|w| w.contact == held.contact);
            let Some(wanted) = wanted else {
                continue;
            };
            let moved = (wanted.x, wanted.y) != (held.x, held.y);
            let lifted = wanted.phase == FingerPhase::Lifted;
            lifts |= lifted;
            lifts_elsewhere |= lifted && moved;
            moves |= !lifted && (moved || wanted.radius != held.radius);
            frame.push(TouchContact {
                slot: held.slot,
                phase: TouchPhase::Move,
                x: wanted.x,
                y: wanted.y,
                radius: wanted.radius,
            });
        }
        if lifts_elsewhere {
            return Some((frame, Vec::new()));
        }
        if lifts {
            for (contact, held) in frame.iter_mut().zip(&self.held) {
                let lifted = self
                    .wanted
                    .iter()
                    .any(|w| w.contact == held.contact && w.phase == FingerPhase::Lifted);
                if lifted {
                    *contact = held.as_contact(TouchPhase::Up);
                }
            }
            return Some((frame, Vec::new()));
        }
        let mut new = Vec::new();
        for wanted in &self.wanted {
            let known = self.held.iter().any(|held| held.contact == wanted.contact);
            if known || self.done.contains(&wanted.contact) {
                continue;
            }
            let slot = (0..MAX_FINGERS_DOWN as u8)
                .find(|slot| frame.iter().all(|contact| contact.slot != *slot));
            let Some(slot) = slot else {
                self.done.push(wanted.contact);
                continue;
            };
            new.push(wanted.contact);
            frame.push(TouchContact {
                slot,
                phase: TouchPhase::Down,
                x: wanted.x,
                y: wanted.y,
                radius: wanted.radius,
            });
        }
        (moves || !new.is_empty()).then_some((frame, new))
    }
}

impl<A: TouchApi + Default> Default for TouchDevice<A> {
    fn default() -> Self {
        Self::new(A::default())
    }
}

impl<A: TouchApi> Drop for TouchDevice<A> {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eternal_wire::v2::control::Finger;
    use std::collections::BTreeMap;

    const SCREEN: CaptureGeometry = CaptureGeometry {
        left: -1920,
        top: 40,
        width: 1920,
        height: 1080,
    };

    /// Windows' rules for a touch device: a frame that breaks one is refused
    /// and ends every contact.
    #[derive(Debug, Default)]
    struct Windows {
        devices: u32,
        open: Option<u32>,
        refuse_device: bool,
        not_ready: bool,
        refuse_next: bool,
        down: BTreeMap<u8, (i32, i32)>,
        frames: Vec<Vec<TouchContact>>,
        /// Contacts Windows ended with an up, and those it cancelled.
        ups: usize,
        cancels: usize,
        broken: Vec<String>,
    }

    impl Windows {
        fn check(&self, frame: &[TouchContact]) -> Result<(), String> {
            if frame.is_empty() || frame.len() > MAX_FINGERS_DOWN {
                return Err(format!("{} contacts", frame.len()));
            }
            for slot in self.down.keys() {
                if frame.iter().filter(|c| c.slot == *slot).count() != 1 {
                    return Err(format!("slot {slot} isn't named once"));
                }
            }
            for contact in frame {
                let held = self.down.get(&contact.slot);
                let fits = match contact.phase {
                    TouchPhase::Down => held.is_none(),
                    TouchPhase::Move => held.is_some(),
                    TouchPhase::Up => held == Some(&(contact.x, contact.y)),
                };
                if !fits || usize::from(contact.slot) >= MAX_FINGERS_DOWN {
                    return Err(format!("{contact:?} after {held:?}"));
                }
            }
            Ok(())
        }
    }

    impl TouchApi for &mut Windows {
        type Handle = u32;
        type Error = &'static str;
        fn create(&mut self) -> Result<u32, &'static str> {
            assert_eq!(self.open, None, "one device at a time");
            if self.refuse_device {
                return Err("no");
            }
            self.devices += 1;
            self.open = Some(self.devices);
            Ok(self.devices)
        }
        fn destroy(&mut self, handle: u32) {
            assert_eq!(self.open.take(), Some(handle));
            self.cancels += self.down.len();
            self.down.clear();
        }
        fn inject(&mut self, handle: u32, frame: &[TouchContact]) -> Taken {
            assert_eq!(self.open, Some(handle));
            if self.not_ready {
                return Taken::NotYet;
            }
            let checked = self.check(frame);
            if let Err(why) = &checked {
                self.broken.push(why.clone());
            }
            if checked.is_err() || std::mem::take(&mut self.refuse_next) {
                self.cancels += self.down.len();
                self.down.clear();
                return Taken::No;
            }
            for contact in frame {
                match contact.phase {
                    TouchPhase::Down | TouchPhase::Move => {
                        self.down.insert(contact.slot, (contact.x, contact.y));
                    }
                    TouchPhase::Up => {
                        self.ups += 1;
                        self.down.remove(&contact.slot);
                    }
                }
            }
            self.frames.push(frame.to_vec());
            Taken::Yes
        }
    }

    /// A device, its Windows and a clock.
    struct Desk<'a> {
        touch: TouchDevice<&'a mut Windows>,
        now: Instant,
        number: u32,
    }

    impl<'a> Desk<'a> {
        fn new(windows: &'a mut Windows) -> Self {
            Self {
                touch: TouchDevice::new(windows),
                now: Instant::now(),
                number: 0,
            }
        }
        fn windows(&mut self) -> &mut Windows {
            self.touch.api
        }
        fn say(&mut self, fingers: &[Finger]) {
            self.say_as(1, fingers, false);
        }
        fn say_as(&mut self, session: u32, fingers: &[Finger], late: bool) {
            self.number += 1;
            let message = message(self.number, fingers);
            self.touch
                .fingers(session, &message, SCREEN, late, self.now);
        }
        fn wait(&mut self, ms: u64) {
            for _ in 0..ms / 50 {
                self.now += Duration::from_millis(50);
                self.touch.tick(Some(SCREEN), self.now);
            }
        }
        /// The phases of each frame since the last look.
        fn phases(&mut self) -> Vec<Vec<TouchPhase>> {
            std::mem::take(&mut self.windows().frames)
                .iter()
                .map(|frame| frame.iter().map(|contact| contact.phase).collect())
                .collect()
        }
    }

    fn message(number: u32, fingers: &[Finger]) -> Fingers {
        Fingers {
            number,
            client_time_us: 0,
            fingers: fingers.to_vec(),
        }
    }

    fn finger(contact: u8, phase: FingerPhase, x_norm: u16) -> Finger {
        Finger {
            contact,
            phase,
            x_norm,
            y_norm: 30_000,
            radius: 400,
        }
    }

    fn down(contact: u8, x: u16) -> Finger {
        finger(contact, FingerPhase::Down, x)
    }

    fn lifted(contact: u8, x: u16) -> Finger {
        finger(contact, FingerPhase::Lifted, x)
    }

    use TouchPhase::{Down, Move, Up};

    #[test]
    fn a_tap_goes_down_and_up_where_it_was() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        assert_eq!(desk.windows().devices, 0, "nobody touched yet");
        desk.say(&[down(1, 32_768)]);
        desk.say(&[lifted(1, 32_768)]);
        // The iPad goes on naming it for a while.
        desk.say(&[lifted(1, 32_768)]);
        desk.say(&[]);
        desk.wait(1000);
        let frames = desk.windows().frames.clone();
        let (x, y) = norm_to_output_pixel(32_768, 30_000, SCREEN);
        let contact = |phase| TouchContact {
            slot: 0,
            phase,
            x,
            y,
            radius: 11,
        };
        assert_eq!(frames, [vec![contact(Down)], vec![contact(Up)]]);
        desk.touch.reset();
        assert_eq!(desk.windows().open, None, "no touchscreen once it's over");
    }

    #[test]
    fn a_finger_lifts_where_it_moved_to_last() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.say(&[down(1, 100), down(2, 9_000)]);
        desk.say(&[lifted(1, 5_000), down(2, 9_500)]);
        assert_eq!(
            desk.phases(),
            [vec![Down, Down], vec![Move, Move], vec![Up, Move]]
        );
        assert!(desk.windows().broken.is_empty());
    }

    #[test]
    fn a_tap_whose_start_was_lost_still_taps_once() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.say(&[lifted(9, 700)]);
        desk.say(&[lifted(9, 700)]);
        assert_eq!(desk.phases(), [[Down], [Up]]);
    }

    #[test]
    fn a_second_tap_comes_after_the_first_ones_end() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.say(&[down(1, 700)]);
        desk.say(&[lifted(1, 700), down(2, 700)]);
        desk.say(&[lifted(1, 700), lifted(2, 700)]);
        assert_eq!(desk.phases(), [[Down], [Up], [Down], [Up]]);
    }

    #[test]
    fn ten_fingers_come_down_and_lift_in_any_order() {
        for step in [1, 3, 7, 9] {
            let mut windows = Windows::default();
            let mut desk = Desk::new(&mut windows);
            let mut fingers: Vec<_> = Vec::new();
            for n in 0..10u8 {
                fingers.push(down(n, 1000 * u16::from(n * step % 10)));
                desk.say(&fingers);
                assert_eq!(desk.windows().down.len(), usize::from(n) + 1);
            }
            // An eleventh waits outside, also once there is room.
            fingers.push(down(77, 5));
            desk.say(&fingers);
            assert_eq!(desk.windows().down.len(), 10);
            for n in 0..10u8 {
                let index = usize::from(n * step % 10);
                fingers[index].phase = FingerPhase::Lifted;
                desk.say(&fingers);
                assert_eq!(desk.windows().down.len(), 9 - usize::from(n));
            }
            assert_eq!(desk.windows().broken, Vec::<String>::new());
            assert_eq!((desk.windows().ups, desk.windows().cancels), (10, 0));
        }
    }

    #[test]
    fn a_resting_finger_is_named_again_before_it_expires() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.say(&[down(1, 700)]);
        for _ in 0..20 {
            desk.wait(100);
            desk.say(&[down(1, 700)]);
        }
        let phases = desk.phases();
        assert_eq!(phases.len(), 41, "one for each look, every 50 ms");
        assert_eq!(desk.windows().down.len(), 1);
    }

    #[test]
    fn a_finger_nobody_names_any_more_is_cancelled_and_stays_out() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.say(&[down(1, 700)]);
        desk.wait(500);
        assert_eq!(desk.windows().cancels, 1, "silence");
        // The way is back, and the finger never lifted.
        desk.say(&[down(1, 900)]);
        assert!(desk.windows().down.is_empty());
        desk.say(&[lifted(1, 900)]);
        assert_eq!(desk.windows().ups, 0, "nor is its end a tap");
        desk.say(&[down(2, 900)]);
        assert_eq!(desk.windows().down.len(), 1);
        // Every message with its end was lost.
        desk.say(&[]);
        assert_eq!((desk.windows().ups, desk.windows().cancels), (0, 2));
    }

    #[test]
    fn a_cancelled_finger_takes_the_others_along_but_no_new_one() {
        for end in [vec![], vec![finger(1, FingerPhase::Cancelled, 700)]] {
            let mut windows = Windows::default();
            let mut desk = Desk::new(&mut windows);
            desk.say(&[down(1, 700), down(2, 900)]);
            let mut fingers = end;
            fingers.extend([down(2, 950), down(3, 5_000)]);
            desk.say(&fingers);
            assert_eq!((desk.windows().ups, desk.windows().cancels), (0, 2));
            assert_eq!(desk.windows().down.len(), 1);
            desk.say(&[lifted(2, 950), lifted(3, 5_000)]);
            assert_eq!((desk.windows().ups, desk.windows().cancels), (1, 2));
            assert_eq!(desk.windows().devices, 2);
        }
    }

    #[test]
    fn old_and_repeated_messages_change_nothing() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.number = u32::MAX - 1;
        desk.say(&[down(1, 700)]);
        desk.number = desk.number.wrapping_add(1);
        let lift = message(desk.number, &[lifted(1, 700)]);
        desk.touch.fingers(1, &lift, SCREEN, false, desk.now);
        for number in [u32::MAX, desk.number] {
            let old = message(number, &[down(1, 60_000), down(4, 3)]);
            desk.touch.fingers(1, &old, SCREEN, false, desk.now);
        }
        assert_eq!(desk.phases(), [[Down], [Up]]);
    }

    #[test]
    fn a_late_message_only_ends() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.say(&[down(1, 700), down(2, 9_000)]);
        desk.say_as(
            1,
            &[lifted(1, 5_000), down(2, 20_000), down(3, 1), lifted(4, 1)],
            true,
        );
        assert_eq!(desk.phases(), [vec![Down, Down], vec![Up, Move]]);
        let (x, y) = norm_to_output_pixel(9_000, 30_000, SCREEN);
        assert_eq!(desk.windows().down.values().next(), Some(&(x, y)));
        // The one that came down late counts again only after it lifts.
        desk.say(&[down(2, 20_000), down(3, 1)]);
        assert_eq!(desk.windows().down.len(), 1);
    }

    #[test]
    fn a_new_session_starts_without_the_old_ones_fingers() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.say(&[down(1, 700), down(2, 900)]);
        desk.number = 0;
        desk.say_as(2, &[down(1, 40_000)], false);
        assert_eq!(desk.phases(), [vec![Down, Down], vec![Down]]);
        assert_eq!(desk.windows().cancels, 2);
    }

    #[test]
    fn a_reset_keeps_a_finger_out_until_it_lifts() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.say(&[down(1, 700)]);
        desk.touch.reset();
        desk.say(&[down(1, 800)]);
        assert!(desk.windows().down.is_empty());
        desk.say(&[lifted(1, 800), down(2, 800)]);
        assert_eq!(desk.phases(), [[Down], [Down]]);
        assert_eq!(desk.windows().cancels, 1);
    }

    #[test]
    fn a_display_that_changes_cancels_what_is_on_it() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        let turned = CaptureGeometry {
            width: 1080,
            height: 1920,
            ..SCREEN
        };
        desk.say(&[down(1, 700)]);
        desk.now += Duration::from_millis(50);
        desk.touch.tick(Some(turned), desk.now);
        assert_eq!((desk.windows().ups, desk.windows().cancels), (0, 1));
        let still = message(desk.number + 1, &[down(1, 700)]);
        desk.touch.fingers(1, &still, turned, false, desk.now);
        assert!(desk.windows().down.is_empty());
    }

    #[test]
    fn what_windows_is_not_ready_for_goes_later() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.say(&[down(1, 700)]);
        desk.windows().not_ready = true;
        desk.say(&[lifted(1, 800), down(2, 60)]);
        desk.windows().not_ready = false;
        desk.wait(50);
        assert_eq!(desk.phases(), [[Down], [Move], [Up], [Down]]);
    }

    #[test]
    fn windows_that_never_gets_ready_holds_nothing() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.say(&[down(1, 700)]);
        desk.windows().not_ready = true;
        for _ in 0..13 {
            desk.wait(100);
            desk.say(&[down(1, 700), down(2, 700)]);
        }
        assert_eq!(desk.windows().open, None);
        assert!(!desk.touch.tick_needed());
        // It works again: fingers that are still down stay out.
        desk.windows().not_ready = false;
        desk.say(&[down(1, 700), down(2, 700)]);
        assert!(desk.windows().down.is_empty());
        desk.say(&[down(3, 700)]);
        assert_eq!(desk.windows().down.len(), 1);
    }

    #[test]
    fn a_refused_frame_ends_the_fingers_and_the_next_touch_works() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.say(&[down(1, 700), down(2, 800)]);
        desk.windows().refuse_next = true;
        desk.say(&[down(1, 9_000), down(2, 800)]);
        desk.say(&[down(1, 9_500), down(2, 800)]);
        assert!(desk.windows().down.is_empty());
        desk.say(&[lifted(1, 9_500), lifted(2, 800), down(3, 5)]);
        assert_eq!(desk.windows().down.len(), 1);
        assert_eq!(desk.windows().devices, 2);
    }

    #[test]
    fn a_device_windows_refuses_is_asked_for_again_with_the_next_session() {
        let mut windows = Windows::default();
        let mut desk = Desk::new(&mut windows);
        desk.windows().refuse_device = true;
        assert!(!desk.touch.refused(), "nobody asked yet");
        desk.say(&[down(1, 700)]);
        assert!(desk.touch.refused());
        desk.touch.reset();
        assert!(desk.touch.refused());
        desk.windows().refuse_device = false;
        desk.say(&[down(2, 700)]);
        assert!(desk.touch.refused(), "not in the middle of a session");
        desk.touch.reset();
        assert!(!desk.touch.refused());
        desk.say_as(2, &[down(3, 700)], false);
        assert_eq!(desk.windows().down.len(), 1);
    }

    /// Fingers at random, over a way that loses, repeats and swaps messages,
    /// to a Windows that isn't always ready: no frame ever breaks a rule, and
    /// once all have lifted nothing stays down.
    #[test]
    fn no_order_of_events_breaks_a_rule_or_leaves_a_finger_down() {
        for seed in 1..400u64 {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut roll = |below: u64| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state % below
            };
            let mut windows = Windows::default();
            let mut desk = Desk::new(&mut windows);
            let mut fingers: Vec<Finger> = Vec::new();
            let mut next = 0u8;
            let mut delayed: Option<Fingers> = None;
            for _ in 0..200 {
                fingers.retain(|f| f.phase == FingerPhase::Down || roll(3) > 0);
                for finger in &mut fingers {
                    if finger.phase == FingerPhase::Down {
                        finger.x_norm = roll(65_536) as u16;
                        finger.phase = match roll(12) {
                            0 => FingerPhase::Lifted,
                            1 => FingerPhase::Cancelled,
                            _ => FingerPhase::Down,
                        };
                    }
                }
                let on = fingers.iter().filter(|f| f.phase == FingerPhase::Down);
                if on.count() < 10 && roll(3) == 0 {
                    fingers.push(down(next, roll(65_536) as u16));
                    next = next.wrapping_add(1);
                }
                desk.number += 1;
                let new = message(desk.number, &fingers);
                desk.windows().not_ready = roll(8) == 0;
                desk.windows().refuse_next = roll(40) == 0;
                let mut arrives = match roll(6) {
                    0 => vec![],
                    1 => vec![new.clone(), new],
                    2 => delayed.replace(new).into_iter().collect(),
                    _ => vec![new],
                };
                if roll(4) == 0 {
                    arrives.extend(delayed.take());
                }
                for message in arrives {
                    let late = roll(20) == 0;
                    desk.touch.fingers(1, &message, SCREEN, late, desk.now);
                }
                if roll(30) == 0 {
                    desk.touch.reset();
                }
                desk.now += Duration::from_millis(roll(30));
                if roll(3) == 0 {
                    desk.touch.tick(Some(SCREEN), desk.now);
                }
            }
            desk.windows().not_ready = false;
            desk.windows().refuse_next = false;
            for finger in &mut fingers {
                finger.phase = FingerPhase::Lifted;
            }
            desk.say(&fingers);
            assert!(desk.windows().down.is_empty(), "seed {seed}");
            assert!(!desk.touch.tick_needed(), "seed {seed}");
            assert_eq!(desk.windows().broken, Vec::<String>::new(), "seed {seed}");
        }
    }
}
