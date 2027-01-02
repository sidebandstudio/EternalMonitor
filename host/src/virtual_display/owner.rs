//! The thread that owns the second-screen display.
//!
//! Displays outlive pipeline generations (a codec or settings change
//! restarts capture, not the display), and the private API's objects are
//! not thread-safe, so one long-lived thread holds the [`SecondScreen`] and
//! capture asks it for a display. The requests are plain messages: if macOS 26
//! turns out to need a restartable helper process to own displays, the same
//! requests go over a pipe to it instead of a channel to this thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use super::{DisplayError, Keeper, LiveClient, VirtualDisplay, VirtualDisplayManager, Want};
use crate::arrangement::{Desk, NotMoved};
use crate::display_profile::DisplayProfile;

/// Covers a recreation: removal (2 s) and creation (3 s) with margin.
pub(crate) const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the thread sleeps when there are no displays at all.
const IDLE_WAKE: Duration = Duration::from_secs(60);
/// How often the thread observes the session state.
const PRESENCE_POLL: Duration = Duration::from_millis(500);

enum Request {
    Want {
        want: Want,
        reply: mpsc::Sender<Result<Option<VirtualDisplay>, DisplayError>>,
    },
    Release {
        reply: mpsc::Sender<Result<(), DisplayError>>,
    },
    /// Second screen off, if `current` still says so when the owner gets
    /// to it.
    Off {
        current: Box<dyn FnOnce() -> bool + Send>,
        reply: mpsc::Sender<Result<bool, DisplayError>>,
    },
    /// The user moved the device on the desk.
    Arrange { desk: Arc<Desk> },
    /// The user asked for the second screen again.
    TryAgain,
}

pub struct DisplayOwner {
    requests: mpsc::Sender<Request>,
    placing: Arc<AtomicBool>,
}

/// The owner's answer to a [`Want`], on its way.
pub struct Asked(mpsc::Receiver<Result<Option<VirtualDisplay>, DisplayError>>);

impl Asked {
    /// The answer, waiting up to `timeout` for it: making a display takes
    /// seconds.
    pub fn answer(
        &self,
        timeout: Duration,
    ) -> Option<Result<Option<VirtualDisplay>, DisplayError>> {
        match self.0.recv_timeout(timeout) {
            Ok(answer) => Some(answer),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => Some(Err(not_answering())),
        }
    }
}

pub(crate) fn not_answering() -> DisplayError {
    DisplayError::CreateFailed("the display owner is not answering".into())
}

impl DisplayOwner {
    /// Starts the owner thread. `make` runs on it, so the manager never
    /// crosses threads. If it fails, every request reports why.
    ///
    /// `live` reads the transport's session as it is now: the connected
    /// client and its saved profile, or `None`. The thread is the single
    /// source of truth for which device it serves: it reads `live` at the
    /// start of every turn (every request, and every `PRESENCE_POLL`
    /// otherwise), and requests only carry a device hint. It removes a
    /// display whose session has been gone for the grace period, whether or
    /// not anything asks.
    ///
    /// `save_first` saves the default profile of a device that has none,
    /// without replacing one saved meanwhile. It is the only profile write
    /// the owner makes, and capture makes none. It runs after the request
    /// that called for it is answered; a save that did not happen is tried
    /// again on a later turn (`Keeper::save_first_profile`).
    ///
    /// `keep_size` keeps a size the user gave a device's display in macOS'
    /// settings; the next `live` has it.
    ///
    /// None of them may touch the disk, or every answer
    /// after them waits for it: the host reads a `ProfileView` and hands
    /// saves to a `ProfileIo` thread (`capture::mac_screen::spawn_owner`).
    pub fn spawn<M, F>(
        make: F,
        mut live: impl FnMut() -> Option<LiveClient> + Send + 'static,
        save_first: impl FnMut(u64, DisplayProfile) + Send + 'static,
        keep_size: impl FnMut(u64, (u32, u32)) + Send + 'static,
    ) -> std::io::Result<Self>
    where
        M: VirtualDisplayManager + 'static,
        F: FnOnce() -> Result<M, DisplayError> + Send + 'static,
    {
        let (requests, incoming) = mpsc::channel();
        let placing = Arc::new(AtomicBool::new(false));
        let now_placing = Arc::clone(&placing);
        std::thread::Builder::new()
            .name("display-owner".into())
            .spawn(move || {
                let mut keeper = make().map(|manager| {
                    Keeper::new(manager)
                        .saving_first_profiles(save_first)
                        .keeping_sizes(keep_size)
                });
                if let Err(error) = &keeper {
                    tracing::warn!(%error, "Second-screen displays are unavailable");
                }
                loop {
                    let wait = match &keeper {
                        Ok(keeper) => keeper.expires_at().map_or(PRESENCE_POLL, |at| {
                            at.saturating_duration_since(Instant::now())
                                .min(PRESENCE_POLL)
                        }),
                        Err(_) => IDLE_WAKE,
                    };
                    let request = match incoming.recv_timeout(wait) {
                        Ok(request) => Some(request),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    let session = live();
                    match request {
                        Some(Request::Want { want, reply }) => {
                            let result = match &mut keeper {
                                Ok(keeper) => keeper
                                    .serve(session.as_ref(), Some(want), Instant::now())
                                    .expect("a request is answered"),
                                Err(error) if want.enabled && want.device.is_some() => {
                                    Err(error.clone())
                                }
                                Err(_) => Ok(None),
                            };
                            let _ = reply.send(result);
                        }
                        Some(Request::Off { current, reply }) => {
                            let result = match &mut keeper {
                                Ok(keeper) if current() => keeper
                                    .serve(session.as_ref(), Some(Want::off()), Instant::now())
                                    .expect("a request is answered")
                                    .map(|_| true),
                                Ok(_) => {
                                    tracing::info!("A second-screen off request was overtaken; keeping the display");
                                    Ok(false)
                                }
                                Err(_) => Ok(false),
                            };
                            let _ = reply.send(result);
                        }
                        Some(Request::Arrange { desk }) => {
                            arrange(&desk, keeper.as_mut().ok(), session.as_ref(), &mut live);
                        }
                        Some(Request::TryAgain) => {
                            if let Ok(keeper) = &mut keeper {
                                keeper.try_again();
                            }
                        }
                        Some(Request::Release { reply }) => {
                            let result = match &mut keeper {
                                Ok(keeper) => keeper.release(),
                                Err(_) => Ok(()),
                            };
                            let _ = reply.send(result);
                        }
                        None => {
                            if let Ok(keeper) = &mut keeper {
                                keeper.serve(session.as_ref(), None, Instant::now());
                            }
                        }
                    }
                    // Answered first: no reply waits for the store.
                    if let Ok(keeper) = &mut keeper {
                        now_placing.store(keeper.placing(), Ordering::SeqCst);
                        keeper.save_first_profile(session.as_ref(), Instant::now());
                    }
                }
                if let Ok(keeper) = &mut keeper {
                    let _ = keeper.release();
                }
            })?;
        Ok(Self { requests, placing })
    }

    fn ask<T>(
        &self,
        request: impl FnOnce(mpsc::Sender<Result<T, DisplayError>>) -> Request,
    ) -> Result<T, DisplayError> {
        let (reply, answer) = mpsc::channel();
        self.requests
            .send(request(reply))
            .map_err(|_| not_answering())?;
        answer
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(|_| not_answering())?
    }

    /// Asks for the display to capture now, for the live session (see
    /// `Keeper::serve`); `None` to mirror. Returns at once.
    pub fn ask_for(&self, want: Want) -> Asked {
        let (reply, answer) = mpsc::channel();
        // A dead owner drops `reply`, which the answer then says.
        let _ = self.requests.send(Request::Want { want, reply });
        Asked(answer)
    }

    /// The user wants a second screen that couldn't be made tried again.
    pub fn try_again(&self) {
        let _ = self.requests.send(Request::TryAgain);
    }

    /// A new display is still being put on its side.
    pub fn placing(&self) -> bool {
        self.placing.load(Ordering::SeqCst)
    }

    /// [`Self::ask_for`], answered.
    #[cfg(test)]
    pub fn want(&self, want: Want) -> Result<Option<VirtualDisplay>, DisplayError> {
        self.ask(|reply| Request::Want { want, reply })
    }

    /// Second screen was switched off at some point: remove the display,
    /// but only if `current`, asked on the owner thread just before, says
    /// that switch is still the latest. A request that waited while the
    /// user switched on again (and a newer display was made) is ignored.
    /// Returns whether it applied.
    pub fn off_if_current(
        &self,
        current: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<bool, DisplayError> {
        self.ask(|reply| Request::Off {
            current: Box::new(current),
            reply,
        })
    }

    /// Move the display to the side the user last asked `desk` for. Returns
    /// at once; how it went is in `desk`.
    pub fn arrange(&self, desk: Arc<Desk>) {
        let _ = self.requests.send(Request::Arrange { desk });
    }

    /// Removes the display now, and says whether it is gone.
    pub fn release(&self) -> Result<(), DisplayError> {
        self.ask(|reply| Request::Release { reply })
    }

    /// Removes the display while the host quits. Returns at once: macOS
    /// tells a program that a display is gone through its main thread, and
    /// that is the one quitting. Waiting there would last until the timeout.
    pub fn release_at_quit(&self) {
        let (reply, _) = mpsc::channel();
        let _ = self.requests.send(Request::Release { reply });
    }
}

/// [`Request::Arrange`]: the last side asked for. A failed move leaves the
/// screens as they were, and the home page says so.
fn arrange<M: VirtualDisplayManager>(
    desk: &Desk,
    keeper: Option<&mut Keeper<M>>,
    session: Option<&LiveClient>,
    live: &mut impl FnMut() -> Option<LiveClient>,
) {
    let Some(side) = desk.pending(session.map(|live| live.client.device_id)) else {
        return;
    };
    let result = keeper.map_or(Err(NotMoved::NotExtended), |keeper| {
        keeper.move_to(side, session)
    });
    match &result {
        Ok(_) => tracing::info!(?side, "Moved the second screen beside the Mac's screens"),
        Err(error) => tracing::warn!(?side, ?error, "Could not move the second screen"),
    }
    let id = |client: &LiveClient| client.client.device_id;
    // Gone meanwhile, it can't have moved.
    let still_there = session
        .map(id)
        .filter(|_| result.is_ok() || live().is_some());
    desk.done(still_there, side, &result);
}

#[cfg(test)]
mod tests {
    use super::super::fake::{FakeDisplays, Op};
    use super::*;
    use crate::display_profile::{ClientScreen, ProfileIo, ProfileStore, ProfileView};
    use std::sync::{Arc, Mutex};

    const DUO: u64 = 0xd0;

    fn duo() -> LiveClient {
        LiveClient {
            client: ClientScreen {
                device_id: DUO,
                screen_px: (1398, 2034),
                refresh_hz: 120,
            },
            device_name: "Duo".into(),
            saved: None,
            side: None,
            size: None,
        }
    }

    fn want(saw_client: bool, grace: Duration) -> Want {
        Want {
            enabled: true,
            grace,
            device: saw_client.then_some(DUO),
        }
    }

    /// FakeDisplays that reports its operations as they happen.
    struct Reporting(FakeDisplays, mpsc::Sender<Op>);

    impl VirtualDisplayManager for Reporting {
        fn create(
            &mut self,
            spec: &super::super::DisplaySpec,
        ) -> Result<VirtualDisplay, DisplayError> {
            let _ = self.1.send(Op::Create(spec.clone()));
            self.0.create(spec)
        }
        fn change_mode(
            &mut self,
            display: &VirtualDisplay,
            spec: &super::super::DisplaySpec,
        ) -> Result<VirtualDisplay, DisplayError> {
            self.0.change_mode(display, spec)
        }
        fn set_size(
            &mut self,
            display: &VirtualDisplay,
            size: (u32, u32),
        ) -> Result<(), DisplayError> {
            self.0.set_size(display, size)
        }
        fn remove(&mut self, display: &VirtualDisplay) -> Result<(), DisplayError> {
            let _ = self.1.send(Op::Remove(display.id));
            self.0.remove(display)
        }
        fn bounds(
            &self,
            display: &VirtualDisplay,
        ) -> Option<crate::input::mac::display::DisplayBounds> {
            self.0.bounds(display)
        }
        fn move_to(
            &mut self,
            side: crate::arrangement::Placement,
        ) -> Result<Vec<crate::arrangement::Screen>, NotMoved> {
            self.0.move_to(side)
        }
        fn screens(&mut self) -> Vec<crate::arrangement::Screen> {
            self.0.screens()
        }
    }

    /// An owner over reporting fakes whose live session is `session`.
    fn owner(session: Arc<Mutex<Option<LiveClient>>>) -> (DisplayOwner, mpsc::Receiver<Op>) {
        let (ops_tx, ops) = mpsc::channel();
        let owner = DisplayOwner::spawn(
            move || Ok(Reporting(FakeDisplays::default(), ops_tx)),
            move || session.lock().unwrap().clone(),
            |_, _| {},
            |_, _| {},
        )
        .unwrap();
        (owner, ops)
    }

    #[test]
    fn the_owner_keeps_the_display_across_requests_and_releases_it_on_quit() {
        let (owner, ops) = owner(Arc::new(Mutex::new(Some(duo()))));
        let grace = Duration::from_secs(60);
        let first = owner.want(want(true, grace)).unwrap().unwrap();
        // A pass that saw no client keeps capturing the same display.
        assert_eq!(owner.want(want(false, grace)), Ok(Some(first)));
        assert_eq!(owner.want(want(true, grace)), Ok(Some(first)));
        owner.release().unwrap();
        owner.release().unwrap();
        let history: Vec<_> = ops.try_iter().collect();
        assert_eq!(history.len(), 2, "one create, one remove: {history:?}");
        assert_eq!(history[1], Op::Remove(first.id));
    }

    /// macOS takes the display away at once, but says so only to a main
    /// thread that isn't waiting.
    #[test]
    fn quitting_removes_the_display_and_does_not_wait_for_it() {
        let (ops_tx, ops) = mpsc::channel();
        let displays = FakeDisplays {
            fail_remove: true,
            ..Default::default()
        };
        let owner = DisplayOwner::spawn(
            move || Ok(Reporting(displays, ops_tx)),
            || Some(duo()),
            |_, _| {},
            |_, _| {},
        )
        .unwrap();
        let shown = owner.want(want(true, Duration::from_secs(60)));
        let id = shown.unwrap().unwrap().id;
        owner.release_at_quit();
        let removed = ops.iter().find(|op| matches!(op, Op::Remove(_)));
        assert_eq!(removed, Some(Op::Remove(id)));
    }

    #[test]
    fn the_owner_keeps_a_connected_display_and_removes_it_after_the_session_ends() {
        let session = Arc::new(Mutex::new(Some(duo())));
        let (owner, ops) = owner(session.clone());
        let tiny = Duration::from_millis(100);
        let first = owner.want(want(true, tiny)).unwrap().unwrap();
        assert!(matches!(ops.recv().unwrap(), Op::Create(_)));
        // Nothing asks for longer than the grace period, but the session
        // stays up: nothing is removed, and the next request gets the same
        // display.
        assert!(ops
            .recv_timeout(super::super::MIN_GRACE + Duration::from_secs(1))
            .is_err());
        assert_eq!(owner.want(want(false, tiny)), Ok(Some(first)));
        assert_eq!(owner.want(want(true, tiny)), Ok(Some(first)));
        // The session ends; nothing asks, and the display goes once the
        // (minimum) grace period has passed.
        let gone = std::time::Instant::now();
        *session.lock().unwrap() = None;
        assert_eq!(
            ops.recv_timeout(Duration::from_secs(10)),
            Ok(Op::Remove(first.id))
        );
        assert!(gone.elapsed() >= super::super::MIN_GRACE);
    }

    #[test]
    fn a_request_naming_another_device_than_the_live_one_changes_nothing() {
        let session = Arc::new(Mutex::new(Some(duo())));
        let (owner, ops) = owner(session.clone());
        let grace = Duration::from_secs(60);
        let first = owner.want(want(true, grace)).unwrap().unwrap();
        assert!(matches!(ops.recv().unwrap(), Op::Create(_)));
        let other = Want {
            device: Some(7),
            ..want(true, grace)
        };
        assert_eq!(owner.want(other), Ok(Some(first)));
        assert!(ops.try_recv().is_err(), "no create, remove or change");
    }

    /// An owner wired as the host wires it (`capture::mac_screen`), over
    /// `dir`'s profiles: the live session's saved profile comes from the
    /// profile thread's view, and first saves are handed to that thread.
    /// The live device is `session`'s, and `asked` counts first saves.
    fn owner_with_profiles(
        dir: &std::path::Path,
        session: Arc<Mutex<LiveClient>>,
    ) -> (
        DisplayOwner,
        Arc<std::sync::atomic::AtomicUsize>,
        ProfileView,
    ) {
        let io =
            ProfileIo::spawn(ProfileStore::at(Some(dir.join("display-profiles.json")))).unwrap();
        let (view, live) = (io.view(), io.view());
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = asked.clone();
        let owner = DisplayOwner::spawn(
            || Ok(FakeDisplays::default()),
            move || {
                let session = session.lock().unwrap().clone();
                Some(LiveClient {
                    saved: live.get(session.client.device_id),
                    ..session
                })
            },
            move |device_id, profile| {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                io.save_if_absent(device_id, profile);
            },
            |_, _| {},
        )
        .unwrap();
        (owner, asked, view)
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("eternal-owner-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_busy_profile_store_never_slows_the_answers_and_the_first_save_follows_once() {
        use std::sync::atomic::Ordering;
        let dir = temp_dir("busy");
        let path = dir.join("display-profiles.json");
        // Another writer, in any process, holds the profiles' lock.
        let held = std::fs::File::create(dir.join("display-profiles.json.lock")).unwrap();
        held.lock().unwrap();
        let (owner, asked, view) = owner_with_profiles(&dir, Arc::new(Mutex::new(duo())));
        let grace = Duration::from_secs(60);
        let mut display = None;
        for pass in 0..10 {
            let started = Instant::now();
            let answer = owner.want(want(true, grace)).unwrap();
            assert!(
                started.elapsed() < Duration::from_millis(50),
                "pass {pass} took {:?}",
                started.elapsed()
            );
            assert!(answer.is_some());
            display = display.or(answer);
            assert_eq!(answer, display);
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1, "tried once, then waits");
        std::thread::sleep(Duration::from_millis(100));
        assert!(!path.exists(), "nothing written while the lock is held");
        assert_eq!(view.get(DUO), None);
        // The lock is released: the owner's next try saves, within
        // SAVE_RETRY and a poll, whether or not capture asks meanwhile.
        let released = Instant::now();
        drop(held);
        let deadline = released + super::super::SAVE_RETRY + Duration::from_secs(2);
        while view.get(DUO).is_none() {
            assert!(Instant::now() < deadline, "never saved");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(released.elapsed() <= super::super::SAVE_RETRY + PRESENCE_POLL * 2);
        assert_eq!(
            ProfileStore::at(Some(path.clone())).get(DUO),
            display.map(|display| display.profile)
        );
        // Saved once: the view now has it, so later turns try nothing.
        let saved = std::fs::metadata(&path).unwrap().modified().unwrap();
        for _ in 0..5 {
            assert_eq!(owner.want(want(true, grace)).unwrap(), display);
            std::thread::sleep(PRESENCE_POLL / 2);
        }
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), saved);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn first_saves_never_delay_the_answers() {
        use std::sync::atomic::Ordering;
        const PASSES: u64 = 250;
        const PER_DEVICE: u64 = 5;
        let dir = temp_dir("timing");
        let session = Arc::new(Mutex::new(duo()));
        let (owner, asked, view) = owner_with_profiles(&dir, session.clone());
        let grace = Duration::from_secs(60);
        // A fresh device every few passes: each one's first pass hands a
        // save over, which the profile thread writes and syncs while the
        // passes go on, a couple of milliseconds apart.
        let mut waits = Vec::new();
        for pass in 0..PASSES {
            let device = 0x100 + pass / PER_DEVICE;
            session.lock().unwrap().client.device_id = device;
            let started = Instant::now();
            let answer = owner.want(Want {
                device: Some(device),
                ..want(true, grace)
            });
            waits.push(started.elapsed());
            assert!(matches!(answer, Ok(Some(_))), "{answer:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
        let devices = PASSES / PER_DEVICE;
        let saved_during = (0..devices)
            .filter(|n| view.get(0x100 + n).is_some())
            .count();
        let deadline = Instant::now() + Duration::from_secs(10);
        while (0..devices).any(|n| view.get(0x100 + n).is_none()) {
            assert!(Instant::now() < deadline, "not every device was saved");
            std::thread::sleep(Duration::from_millis(10));
        }
        waits.sort();
        let at = |q: usize| waits[(waits.len() - 1) * q / 100];
        let (p50, p95, max) = (at(50), at(95), at(100));
        println!(
            "{PASSES} answers with {devices} first saves ({saved_during} written by the last): \
             p50 {p50:?}, p95 {p95:?}, max {max:?}"
        );
        assert_eq!(
            asked.load(Ordering::SeqCst) as u64,
            devices,
            "one save each"
        );
        // A save that delayed the next answer (about 10 ms each)
        // would put one pass in five over p95. The bound on the
        // maximum leaves room for the scheduler on a loaded machine, which
        // stalls a pass as long with no saves at all.
        assert!(p50 < Duration::from_millis(2), "p50 {p50:?}");
        assert!(p95 < Duration::from_millis(10), "p95 {p95:?}");
        assert!(max < Duration::from_millis(50), "max {max:?}");
        let mut on_disk = ProfileStore::at(Some(dir.join("display-profiles.json")));
        assert!((0..devices).all(|n| on_disk.get(0x100 + n).is_some()));
        drop(owner);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_unavailable_api_is_reported_when_a_display_is_wanted() {
        let owner = DisplayOwner::spawn(
            || -> Result<FakeDisplays, _> {
                Err(DisplayError::Unavailable("no CGVirtualDisplay".into()))
            },
            || Some(duo()),
            |_, _| {},
            |_, _| {},
        )
        .unwrap();
        for _ in 0..2 {
            assert!(matches!(
                owner.want(want(true, Duration::from_secs(60))),
                Err(DisplayError::Unavailable(_))
            ));
        }
        assert_eq!(owner.want(want(false, Duration::from_secs(60))), Ok(None));
        assert_eq!(owner.release(), Ok(()));
    }

    /// What the window does when the user drags the device: the last side
    /// asked for is applied, remembered, and named when macOS refuses.
    #[test]
    fn the_owner_moves_the_display_to_the_last_side_asked_for() {
        use crate::arrangement::Side;
        for refuses_moves in [false, true] {
            let session = Arc::new(Mutex::new(Some(duo())));
            let live = session.clone();
            let owner = DisplayOwner::spawn(
                move || {
                    Ok(FakeDisplays {
                        refuses_moves,
                        ..Default::default()
                    })
                },
                move || live.lock().unwrap().clone(),
                |_, _| {},
                |_, _| {},
            )
            .unwrap();
            let grace = Duration::from_secs(60);
            owner.want(want(true, grace)).unwrap();
            let desk = Arc::new(Desk::default());
            desk.ask(Side::Left);
            desk.ask(Side::Below);
            owner.arrange(desk.clone());
            owner.arrange(desk.clone());
            // Answered after both.
            let display = owner.want(want(true, grace)).unwrap().unwrap();
            assert_eq!(desk.asked(), None);
            assert_eq!(desk.failed().is_some(), refuses_moves);
            assert_eq!(desk.chosen(DUO), (!refuses_moves).then_some(Side::Below));
            assert_eq!(display.bounds.y == 1440.0, !refuses_moves);

            // It left before the move: nothing to say, nothing remembered.
            *session.lock().unwrap() = None;
            desk.connected();
            desk.ask(Side::Above);
            owner.arrange(desk.clone());
            owner.want(want(true, grace)).unwrap();
            assert_eq!((desk.asked(), desk.failed()), (None, None));
            assert_ne!(desk.chosen(DUO), Some(Side::Above));
        }
    }
}
