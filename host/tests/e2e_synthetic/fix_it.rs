//! "Fix it" on the real app without a window: the real supervisor, synthetic
//! capture, x264 and transport with an iPad on them, and the repairs that
//! run in the app ([`ThisPc`]). The PC is healthy, so every answer to
//! "What's going wrong?" has to leave it as it was: the picture goes on,
//! nothing keeps a lock, no setting is different, and nothing is called
//! "Fixed". What would reach Windows itself (its firewall, the display
//! driver, its graphics card setting, other apps) stands in for that one
//! call only.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use eternal_host::capture::second_screen::fake::FakeDisplay;
use eternal_host::control::{GuiControl, VddStatus};
use eternal_host::fix::{
    Act, Answer, Card, Facts, Firewall, Mark, Pc, Phase, Problem, Refused, Session, Setting, Step,
    ThisPc, View,
};
use eternal_host::stats::PIPELINE_STATS;
use eternal_host::vdd_device::DeviceState;

use super::second_screen::{memory_dir, synthetic_env, Host};
use super::*;

/// The picture may stop for a restart of the stream, not for longer.
const PICTURE_GAP: Duration = Duration::from_secs(12);
/// Longer than any repair here takes.
const REPAIR: Duration = Duration::from_secs(150);

/// [`ThisPc`], but for what would change Windows or open another app.
struct OnThisPc {
    pc: ThisPc,
    /// Waits pass this many times as fast.
    quick: u32,
}

impl Pc for OnThisPc {
    fn now(&self) -> Duration {
        self.pc.now() * self.quick
    }

    fn sleep(&mut self, time: Duration) {
        self.pc.sleep(time / self.quick);
    }

    fn look(&mut self) -> Facts {
        Facts {
            firewall: Firewall::Open,
            online: true,
            ..self.pc.look()
        }
    }

    fn driver(&mut self) -> Option<DeviceState> {
        Some(DeviceState::Problem(22))
    }

    fn other_card(&mut self) -> Option<Card> {
        None
    }

    fn card(&mut self) -> Option<String> {
        self.pc.card()
    }

    fn act(&mut self, act: Act) {
        match act {
            Act::ReadFirewall | Act::OpenStore | Act::OpenAppleDevices => {}
            act => self.pc.act(act),
        }
    }

    fn set(&mut self, setting: &Setting) -> Result<(), Refused> {
        assert!(!matches!(setting, Setting::Firewall { .. }), "it is open");
        self.pc.set(setting)
    }

    fn save(&mut self, setting: &Setting) {
        self.pc.save(setting);
    }
}

/// An iPad that shows the stream and says so, on a thread of its own.
struct Ipad {
    pictures: Arc<AtomicU64>,
    leaves: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Ipad {
    fn connect(host: &Host, nonce: u32) -> Self {
        let mut receiver = host.connect(nonce);
        let pictures = Arc::new(AtomicU64::new(0));
        let leaves = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let (pictures, leaves) = (pictures.clone(), leaves.clone());
            move || {
                show_the_stream(&mut receiver, &pictures, &leaves);
                receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
            }
        });
        let ipad = Self {
            pictures,
            leaves,
            thread: Some(thread),
        };
        ipad.shows_more("the first pictures");
        ipad
    }

    fn pictures(&self) -> u64 {
        self.pictures.load(Ordering::SeqCst)
    }

    /// Waits for pictures it hasn't shown yet.
    fn shows_more(&self, when: &str) {
        let before = self.pictures();
        let end = Instant::now() + Duration::from_secs(30);
        while self.pictures() < before + 30 {
            assert!(Instant::now() < end, "{when}: the picture doesn't go on");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn leave(&mut self) {
        self.leaves.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

impl Drop for Ipad {
    fn drop(&mut self) {
        self.leaves.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Puts the pictures together as they come, and reports twice a second, as
/// the iPad does.
fn show_the_stream(receiver: &mut FakeReceiver, pictures: &AtomicU64, leaves: &AtomicBool) {
    let origin = Instant::now();
    let mut reassembler = Reassembler::new();
    let mut report = ReceiverReport::default();
    let mut reported = Instant::now();
    let mut buffer = [0u8; 2048];
    while !leaves.load(Ordering::SeqCst) {
        if reported.elapsed() >= Duration::from_millis(400) {
            reported = Instant::now();
            receiver.send(&ControlMessage::ReceiverReport(report));
        }
        let Ok((len, _)) = receiver.socket.recv_from(&mut buffer) else {
            continue;
        };
        if !matches!(classify(&buffer[..len]), Classified::Media { .. }) {
            continue;
        }
        let (header, payload) = MediaHeader::decode(&buffer[..len]).unwrap();
        if report.stream_epoch != header.stream_epoch {
            report = ReceiverReport {
                stream_epoch: header.stream_epoch,
                decode_fps_x10: 600,
                rtt_ms_x10: 20,
                ..Default::default()
            };
        }
        report.highest_seq = header.frame_seq;
        report.frags_received += 1;
        if let AddOutcome::Completed(_) = reassembler.add_fragment(
            header.frame_seq,
            header.frag_index,
            header.frag_count,
            header.stream_epoch,
            payload,
            stream_time(origin, &header),
        ) {
            report.frames_complete += 1;
            pictures.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Everything a repair may change in the running app.
fn settings(shared: &SharedControl) -> impl PartialEq + std::fmt::Debug {
    (
        shared.target_fps.load(Ordering::SeqCst),
        shared.bitrate_bps.load(Ordering::SeqCst),
        shared.encoder_override.lock().clone(),
        shared.hevc_enabled.load(Ordering::SeqCst),
        shared.vdd_resolutions.lock().choices.clone(),
        shared.capture_target.lock().clone(),
    )
}

/// Waits until the stream is on, or off: a restart turns it off for a moment.
fn streams(on: bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while PIPELINE_STATS.lock().pipeline_running != on {
        assert!(Instant::now() < end, "the stream isn't {on}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The stream and the window take these all the time: a repair that keeps
/// one stops both.
fn locks_are_free(shared: &SharedControl) {
    let wait = Duration::from_secs(5);
    assert!(shared.vdd_problem.try_lock_for(wait).is_some());
    assert!(shared.vdd_status.try_lock_for(wait).is_some());
    assert!(shared.encoder_override.try_lock_for(wait).is_some());
    assert!(shared.capture_block.try_lock_for(wait).is_some());
    assert!(shared.vdd_resolutions.try_lock_for(wait).is_some());
    assert!(shared.session.try_lock_for(wait).is_some());
    assert!(PIPELINE_STATS.try_lock_for(wait).is_some());
}

struct Repair {
    session: Session,
    /// What it wants to save.
    saved: mpsc::Receiver<Setting>,
}

/// The app beside a repair: its locks are free, and the picture goes on.
struct Beside<'a> {
    host: &'a Host,
    ipad: Option<&'a Ipad>,
    pictures: Option<u64>,
    new: Instant,
    end: Instant,
}

impl<'a> Beside<'a> {
    fn new(host: &'a Host, ipad: Option<&'a Ipad>) -> Self {
        Self {
            host,
            ipad,
            pictures: None,
            new: Instant::now(),
            end: Instant::now() + REPAIR,
        }
    }

    fn goes_on(&mut self, view: &View) {
        assert!(Instant::now() < self.end, "it takes too long: {view:?}");
        locks_are_free(&self.host.shared);
        let pictures = self.ipad.map(Ipad::pictures);
        if pictures != self.pictures {
            (self.pictures, self.new) = (pictures, Instant::now());
        }
        assert!(
            pictures.is_none() || self.new.elapsed() < PICTURE_GAP,
            "the picture stopped: {view:?}"
        );
    }
}

fn repair(host: &Host, problem: Problem, quick: u32) -> Repair {
    start(host, problem, quick, || {})
}

fn start(
    host: &Host,
    problem: Problem,
    quick: u32,
    changed: impl Fn() + Send + Sync + 'static,
) -> Repair {
    let (keep, saved) = mpsc::channel();
    let control = GuiControl {
        shared: host.shared.clone(),
        supervisor_tx: host.supervisor_tx.clone(),
    };
    let pc = OnThisPc {
        pc: ThisPc::new(control, keep, || None),
        quick,
    };
    Repair {
        session: Session::start(problem, true, false, Box::new(pc), None, changed),
        saved,
    }
}

impl Repair {
    /// The view once `there`.
    fn until(&self, host: &Host, ipad: Option<&Ipad>, there: impl Fn(&View) -> bool) -> View {
        let mut beside = Beside::new(host, ipad);
        loop {
            let ended = self.session.ended();
            let view = self.session.view();
            if ended || there(&view) {
                return view;
            }
            beside.goes_on(&view);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn finish(&self, host: &Host, ipad: Option<&Ipad>) -> View {
        self.until(host, ipad, |view| !matches!(view.phase, Phase::Checking))
    }

    fn stop(mut self) {
        self.session.stop();
        self.ends();
        assert_eq!(self.saved.try_iter().collect::<Vec<_>>(), []);
    }

    fn ends(&self) {
        let end = Instant::now() + Duration::from_secs(20);
        while !self.session.ended() {
            assert!(Instant::now() < end, "Stop isn't heard");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A repair that waits at every change of its view until the test has seen
/// it, so nothing is over before a test looks.
struct Held {
    repair: Repair,
    changes: mpsc::Receiver<()>,
    go: mpsc::Sender<()>,
}

impl Held {
    fn start(host: &Host, problem: Problem, quick: u32) -> Self {
        let (change, changes) = mpsc::channel();
        let (go, goes) = mpsc::channel();
        let goes = parking_lot::Mutex::new(goes);
        let repair = start(host, problem, quick, move || {
            if change.send(()).is_ok() {
                // Nobody holds it any more: it goes on by itself.
                let _ = goes.lock().recv();
            }
        });
        Self {
            repair,
            changes,
            go,
        }
    }

    /// Lets it go on, with "It's still not right" to everything it says,
    /// until it is in the middle of `step`, where it stays: one that changes
    /// something has changed it. The view there, or none when this PC has
    /// nothing to do there.
    fn halfway(&self, host: &Host, ipad: Option<&Ipad>, step: Step) -> Option<View> {
        let changes = matches!(
            step,
            Step::Restart | Step::LowerQuality | Step::OtherFormat | Step::OtherEncoder
        );
        let mut beside = Beside::new(host, ipad);
        loop {
            let changed = self.changes.recv_timeout(Duration::from_millis(10)).is_ok();
            let view = self.repair.session.view();
            beside.goes_on(&view);
            if !changed {
                if self.repair.session.ended() {
                    return None;
                }
                continue;
            }
            let line = view.lines.last();
            let runs = line.is_some_and(|line| line.step == step && line.result.is_none());
            if runs && (!changes || line.is_some_and(|line| line.note.is_some())) {
                return Some(view);
            }
            match view.phase {
                Phase::Checking => {}
                Phase::Done { .. } => {
                    let good = line.and_then(|line| line.result.as_ref());
                    if good.is_some_and(|(mark, _)| *mark == Mark::Good) {
                        self.repair.session.answer(Answer::StillWrong);
                    }
                }
                _ => return None,
            }
            let _ = self.go.send(());
        }
    }

    /// Nothing holds it any more.
    fn release(self) -> Repair {
        self.repair
    }

    /// Stop is pressed where it is held.
    fn stop(self) {
        let Self {
            mut repair,
            changes,
            go,
        } = self;
        repair.session.stop();
        drop((changes, go));
        repair.stop();
    }
}

fn title(view: &View) -> String {
    match &view.phase {
        Phase::Done { title, .. } => title.english(),
        Phase::You(advice) => advice.title.english(),
        phase => format!("{phase:?}"),
    }
}

/// A host that mirrors, with no second screen chosen.
fn mirrors(display: &FakeDisplay, memory: &std::path::Path) -> Host {
    let host = Host::start(display, memory, SystemTime::now());
    *host.shared.capture_target.lock() = eternal_host::control::CaptureTarget::PrimaryAuto;
    host
}

fn no_display() -> FakeDisplay {
    FakeDisplay::new(None, Duration::from_secs(2))
}

/// `problem` from start to end on a healthy PC: afterwards everything is as
/// it was, and the title is returned.
fn changes_nothing(host: &Host, ipad: &Ipad, problem: Problem, quick: u32) -> String {
    let before = settings(&host.shared);
    let repair = repair(host, problem, quick);
    let view = repair.finish(host, Some(ipad));
    let title = title(&view);
    println!("{problem:?}: {title}");
    assert!(!title.contains("Fixed"), "{problem:?}: {title}");
    assert!(view.kept.is_none(), "{problem:?}: {view:?}");
    repair.stop();
    ipad.shows_more(&format!("after {problem:?}"));
    streams(true);
    locks_are_free(&host.shared);
    assert_eq!(settings(&host.shared), before, "{problem:?}");
    title
}

/// The check to do by hand on a healthy PC, done here first: each of the five
/// answers once, to its end.
#[test]
fn a_healthy_pc_stays_as_it_is_whatever_is_answered() {
    let _env = test_env();
    synthetic_env();
    let memory = memory_dir("fix-healthy");
    let display = no_display();
    let host = mirrors(&display, &memory);
    let ipad = Ipad::connect(&host, 0xF1C5_0001);
    let title = |problem, quick| changes_nothing(&host, &ipad, problem, quick);
    assert_eq!(title(Problem::Reach, 1), "Your iPad is connected");
    title(Problem::Cable, 1);
    assert_eq!(
        title(Problem::SecondScreen, 1),
        "Second screen isn't chosen"
    );
    assert_eq!(title(Problem::Picture, 1), "Is the picture right now?");
    // The same steps, but nobody waits half a minute for them twice.
    assert_eq!(title(Problem::Unsure, 4), "Is the picture right now?");
    assert_eq!(display.toggles(), [], "no second screen was asked for");
    drop(ipad);
    drop(host);
    let _ = std::fs::remove_dir_all(memory);
}

/// The same with a second screen that works.
#[test]
fn a_second_screen_that_works_stays_on() {
    let _env = test_env();
    synthetic_env();
    let memory = memory_dir("fix-second-screen");
    let display = FakeDisplay::new(Some(Duration::ZERO), Duration::from_secs(30));
    let host = Host::start(&display, &memory, SystemTime::now());
    let ipad = Ipad::connect(&host, 0xF1C5_0002);
    let end = Instant::now() + Duration::from_secs(30);
    while host.status() != VddStatus::Active {
        assert!(Instant::now() < end, "{:?}", host.status());
        std::thread::sleep(Duration::from_millis(50));
    }
    let title = changes_nothing(&host, &ipad, Problem::SecondScreen, 1);
    assert_eq!(title, "Your second screen is on");
    assert_eq!(display.toggles().len(), 1, "it was never turned off");
    drop(ipad);
    drop(host);
    let _ = std::fs::remove_dir_all(memory);
}

/// Streaming is off, so no iPad is there. Whatever is answered, it is on
/// afterwards, that is said, and Undo turns it off again.
#[test]
fn a_stream_that_is_off_starts_and_goes_off_again() {
    let _env = test_env();
    synthetic_env();
    let memory = memory_dir("fix-off");
    let display = no_display();
    let host = mirrors(&display, &memory);
    host.supervisor_tx.send(SupervisorCommand::Stop).unwrap();
    streams(false);
    let before = settings(&host.shared);
    for problem in [
        Problem::Reach,
        Problem::Cable,
        Problem::SecondScreen,
        Problem::Picture,
        Problem::Unsure,
    ] {
        let repair = repair(&host, problem, 1);
        let view = repair.finish(&host, None);
        println!("{problem:?}: {}", title(&view));
        streams(true);
        assert!(view.kept.is_some(), "{problem:?}: {view:?}");
        repair.session.answer(Answer::Undo);
        let view = repair.until(&host, None, |view| view.kept.is_none());
        assert!(!view.stuck, "{view:?}");
        streams(false);
        assert_eq!(settings(&host.shared), before, "{problem:?}");
        drop(repair);
        locks_are_free(&host.shared);
    }
    drop(host);
    let _ = std::fs::remove_dir_all(memory);
}

/// The iPad's app is closed while a lower quality is tried.
#[test]
fn an_ipad_that_leaves_in_the_middle_leaves_everything_as_it_was() {
    let _env = test_env();
    synthetic_env();
    let memory = memory_dir("fix-leaves");
    let display = no_display();
    let host = mirrors(&display, &memory);
    let mut ipad = Ipad::connect(&host, 0xF1C5_0003);
    let before = settings(&host.shared);
    let repair = Held::start(&host, Problem::Picture, 6);
    let lower = repair.halfway(&host, Some(&ipad), Step::LowerQuality);
    assert!(lower.is_some());
    assert_ne!(settings(&host.shared), before, "it is lower now");
    ipad.leave();
    let repair = repair.release();
    let view = repair.finish(&host, None);
    assert_eq!(title(&view), "Your iPad isn't connected", "{view:?}");
    assert_eq!(settings(&host.shared), before);
    repair.stop();
    locks_are_free(&host.shared);
    let ipad = Ipad::connect(&host, 0xF1C5_0004);
    drop(ipad);
    drop(host);
    let _ = std::fs::remove_dir_all(memory);
}

/// Stop at each step puts everything back, and the picture goes on.
#[test]
fn stop_at_any_step_leaves_everything_as_it_was() {
    let _env = test_env();
    synthetic_env();
    let memory = memory_dir("fix-stop");
    let display = no_display();
    let host = mirrors(&display, &memory);
    let stop_at = |ipad: Option<&Ipad>, problem: Problem, step: Step| {
        let before = settings(&host.shared);
        let repair = Held::start(&host, problem, 10);
        let runs = repair.halfway(&host, ipad, step).is_some();
        println!("{problem:?} {step:?}: {runs}");
        if matches!(step, Step::LowerQuality | Step::OtherEncoder) {
            assert_ne!(settings(&host.shared), before, "{problem:?} {step:?}");
        } else {
            assert_eq!(settings(&host.shared), before, "{problem:?} {step:?}");
        }
        repair.stop();
        streams(true);
        if let Some(ipad) = ipad {
            ipad.shows_more(&format!("Stop at {step:?}"));
        }
        locks_are_free(&host.shared);
        assert_eq!(settings(&host.shared), before, "{problem:?} {step:?}");
        runs
    };
    for step in [Step::Running, Step::Apps, Step::Network, Step::Firewall] {
        assert!(stop_at(None, Problem::Reach, step), "{step:?}");
    }
    let ipad = Ipad::connect(&host, 0xF1C5_0005);
    for step in [
        Step::Running,
        Step::Sharing,
        Step::Connection,
        Step::Restart,
        Step::LowerQuality,
        Step::OtherEncoder,
    ] {
        assert!(stop_at(Some(&ipad), Problem::Picture, step), "{step:?}");
    }
    drop(ipad);
    drop(host);
    let _ = std::fs::remove_dir_all(memory);
}
