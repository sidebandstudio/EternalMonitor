//! Which sessions carry the camera ([`crate::camera`]).

use std::sync::OnceLock;

use parking_lot::Mutex;

use crate::camera::{Camera, SendTo};

/// The one place that says whether this session may carry the camera: the way
/// its messages take to the device, or `None`.
///
/// Only a private connection may, or the cable, and only with a device that
/// was given the right to it. The messages aren't connected to the private
/// connection yet, and have no form that could be sent without it. So none may.
pub fn way(_session_id: u32) -> Option<SendTo> {
    None
}

/// The sessions whose devices the camera's service knows. They outlive the
/// transport's loop, which starts anew with each change of the stream.
#[derive(Default)]
pub struct CameraSessions(Mutex<Vec<u32>>);

impl CameraSessions {
    /// These are all sessions now, each with its device's name. The service
    /// hears of those that came and may carry the camera, and of those that
    /// are gone.
    pub fn follow(
        &self,
        camera: &OnceLock<Camera>,
        sessions: &[(u32, String)],
        way: impl Fn(u32) -> Option<SendTo>,
    ) {
        let Some(camera) = camera.get() else {
            return;
        };
        let mut known = self.0.lock();
        known.retain(|id| {
            let is_there = sessions.iter().any(|(session, _)| session == id);
            if !is_there {
                camera.left(u64::from(*id));
            }
            is_there
        });
        for (id, name) in sessions {
            if known.contains(id) {
                continue;
            }
            if let Some(send) = way(*id) {
                camera.came(u64::from(*id), name.clone(), send);
                known.push(*id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::camera::wishes::Status;
    use crate::camera::{Program, Programs, Taken};

    /// A program that wants the camera all the time.
    struct Wants;

    impl Programs for Wants {
        fn wanted(&mut self) -> Option<Taken> {
            Some(Taken {
                size: 1,
                at: Instant::now(),
                programs: vec![Program {
                    id: "call".into(),
                    name: None,
                    file: None,
                }],
            })
        }
        fn show(&mut self, _: usize, _: &mut dyn FnMut(&mut [u8])) {}
        fn say(&mut self, _: usize, _: &'static str) {}
        fn clear(&mut self) {}
    }

    fn becomes(camera: &OnceLock<Camera>, status: Status) {
        let end = Instant::now() + Duration::from_secs(30);
        while camera.get().unwrap().shown().status != status {
            assert!(Instant::now() < end, "never {status:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn only_a_session_that_may_carry_the_camera_is_asked() {
        let camera = OnceLock::new();
        let sessions = CameraSessions::default();
        let ipad = [(7, "iPad".to_owned())];
        let private = |id| (id == 7).then(|| Box::new(|_, _: &[u8]| {}) as SendTo);
        // Without the service there is nobody to tell.
        sessions.follow(&camera, &ipad, private);
        let started = Camera::start(true, |on| Ok(on.then_some(Wants))).unwrap();
        assert!(camera.set(started).is_ok());

        sessions.follow(&camera, &[(6, "iPhone".into())], private);
        becomes(&camera, Status::NoDevice);
        sessions.follow(&camera, &ipad, private);
        becomes(&camera, Status::Asking);
        sessions.follow(&camera, &[], private);
        becomes(&camera, Status::NoDevice);
    }

    /// Whatever its number is.
    #[test]
    fn no_session_carries_it_yet() {
        for id in [0, 1, 7, 1 << 31, u32::MAX] {
            assert!(way(id).is_none());
        }
    }
}
