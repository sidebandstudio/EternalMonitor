//! Which sessions carry the camera ([`crate::camera`]).

use std::sync::OnceLock;

use parking_lot::Mutex;

use crate::camera::wishes::Device;
use crate::camera::{Camera, SendTo};
use crate::control::SharedControl;

/// Which device a session's camera is, and the way its messages take there.
/// `None` for a session that may not carry the camera: only a private one may,
/// also over the cable, with a device that was given the right to it
/// ([`camera_device`](super::v3::V3Host::camera_device)).
pub fn way(shared: &SharedControl, session_id: u32) -> Option<(Device, SendTo)> {
    shared.v3.lock().as_ref()?.camera_way(session_id)
}

/// The sessions whose devices the camera's service knows. They outlive the
/// transport's loop, which starts anew with each change of the stream.
#[derive(Default)]
pub struct CameraSessions(Mutex<Vec<(u32, Device)>>);

impl CameraSessions {
    /// These are all sessions now, each with its device's name. The service
    /// hears of the devices that came and may be the camera, and of those that
    /// are gone. One with a new session is still there: its camera goes on.
    pub fn follow(
        &self,
        camera: &OnceLock<Camera>,
        sessions: &[(u32, String)],
        way: impl Fn(u32) -> Option<(Device, SendTo)>,
    ) {
        let Some(camera) = camera.get() else {
            return;
        };
        let mut known = self.0.lock();
        let mut now = Vec::new();
        for (session, name) in sessions {
            let Some((device, send)) = way(*session) else {
                continue;
            };
            if !known.contains(&(*session, device)) {
                camera.came(device, name.clone(), send);
            }
            now.push((*session, device));
        }
        for (_, device) in known.iter() {
            if !now.iter().any(|(_, there)| there == device) {
                camera.left(*device);
            }
        }
        *known = now;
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
        let nowhere = || Box::new(|_, _: &[u8]| {}) as SendTo;
        let private = |id| (id == 7).then(|| (70, nowhere()));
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
    fn no_session_carries_it_without_a_private_connection() {
        let shared = SharedControl::new(0, 10_000_000);
        for id in [0, 1, 7, 1 << 31, u32::MAX] {
            assert!(way(&shared, id).is_none());
        }
    }
}
