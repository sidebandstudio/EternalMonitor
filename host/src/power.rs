//! Power events while an iPad streams. Windows and Linux report sleep
//! and shutdown, Windows also reports sign-out, and macOS reports sleep.
//!
//! The host said goodbye only when its window closed. A PC that slept or
//! shut down mid-stream went silent instead: the iPad showed a lost signal,
//! then tried an address that no longer answered, and no session summary
//! was written, so these drops never reached the diagnostics either. Now the
//! session ends when Windows says the PC is going down: its summary is
//! written first, and an iPad that understands it hears why.
//!
//! Windows waits for none of this for long: about two seconds after a
//! suspend message, and a few seconds after the end-of-session message before
//! it lists the app as holding up shutdown. Each step here is bounded well
//! inside that, and nothing ever asks Windows to wait.

#[cfg(any(windows, test))]
pub(crate) mod wake;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tracing::{debug, info, warn};

use crate::control::SharedControl;
use crate::transport::session::{PowerDown, PowerEvent, SessionEnd};

#[cfg(target_os = "linux")]
pub mod linux;

/// Longest a suspend message waits for the goodbye to leave.
pub const SLEEP_WAIT: Duration = Duration::from_millis(500);
/// Longest the end-of-session message waits for it.
pub const END_SESSION_WAIT: Duration = Duration::from_millis(1500);

/// The current Windows power source, for support logs.
#[cfg(windows)]
pub(crate) fn power_source() -> &'static str {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS::default();
    let ac_line_status = unsafe { GetSystemPowerStatus(&mut status) }
        .ok()
        .map(|()| status.ACLineStatus);
    power_source_text(ac_line_status)
}

#[cfg(any(windows, test))]
fn power_source_text(ac_line_status: Option<u8>) -> &'static str {
    match ac_line_status {
        Some(1) => "ac",
        Some(0) => "battery",
        _ => "unknown",
    }
}

/// Wakes the transport to send a goodbye the PC going down left, and counts
/// the goodbyes it sent, so the message can wait for its own.
#[derive(Debug, Default)]
pub struct Signal {
    wake: tokio::sync::Notify,
    said: AtomicU64,
    /// Loops that send a goodbye when woken: the stream's transport, or the
    /// standby responder between two of its generations.
    senders: AtomicUsize,
}

/// A loop that sends goodbyes runs, until this is dropped.
pub(crate) struct Sending<'a>(&'a Signal);

impl Drop for Sending<'_> {
    fn drop(&mut self) {
        self.0.senders.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Signal {
    /// The caller sends a goodbye whenever [`Self::woken`] resolves, and
    /// says so with [`Self::said`], until the guard is dropped.
    pub(crate) fn sender(&self) -> Sending<'_> {
        self.senders.fetch_add(1, Ordering::SeqCst);
        Sending(self)
    }

    /// Whether a loop would send a goodbye now.
    fn sending(&self) -> bool {
        self.senders.load(Ordering::SeqCst) > 0
    }

    /// A goodbye waits: the transport sends it now, not at its next tick.
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    /// The transport sent a goodbye.
    pub(crate) fn said(&self) {
        self.said.fetch_add(1, Ordering::SeqCst);
    }

    /// Resolves when a goodbye waits for the transport; a wake that came
    /// while the transport was busy is kept for its next look.
    pub(crate) async fn woken(&self) {
        self.wake.notified().await;
    }

    fn count(&self) -> u64 {
        self.said.load(Ordering::SeqCst)
    }
}

/// What Windows told the app, from its window messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    /// WM_POWERBROADCAST PBT_APMSUSPEND.
    Suspend,
    /// WM_POWERBROADCAST PBT_APMRESUMEAUTOMATIC or PBT_APMRESUMESUSPEND.
    Resume,
    /// WM_QUERYENDSESSION: Windows asks whether the session may end. Always
    /// yes, and nothing happens yet: another app can still call it off.
    QueryEndSession,
    /// WM_ENDSESSION: `ending` false when the shutdown was called off.
    /// `close_app` (ENDSESSION_CLOSEAPP) without `logoff`: the PC stays up,
    /// and Restart Manager closes the app because an installer needs its
    /// files, as Setup does on every update.
    EndSession {
        ending: bool,
        logoff: bool,
        close_app: bool,
    },
    /// WM_WTSSESSION_CHANGE WTS_SESSION_LOGOFF.
    SessionLogoff,
    /// WM_CLOSE: someone asks the app to close, as Restart Manager does
    /// after the end of session when the app still runs.
    Close,
}

/// Whether the app quits once `message` is answered, the way it does when
/// its window is closed: Restart Manager closing it for an installer, or a
/// WM_CLOSE. The hidden window stays meanwhile, so sleep and shutdown are
/// still heard should the quit not end the process.
pub fn quits(message: Message) -> bool {
    matches!(
        message,
        Message::Close
            | Message::EndSession {
                ending: true,
                logoff: false,
                close_app: true,
            }
    )
}

/// Longest the end-of-session message waits for the session summary to
/// reach the disk, counted from when the message came. Windows lists the
/// app as holding up shutdown after about five seconds; the goodbye's own
/// wait runs at the same time.
pub const SUMMARY_WAIT: Duration = Duration::from_secs(3);

/// Acts on `message` and returns what the window answers Windows: 1 (TRUE)
/// for WM_POWERBROADCAST and WM_QUERYENDSESSION, 0 otherwise.
pub fn handle(shared: &SharedControl, message: Message) -> isize {
    handle_by(shared, message, None)
}

/// As [`handle`]. With `deadline`, a message that the computer is going
/// down changes nothing unless it gets to the session before then: whoever
/// told it stops waiting at `deadline`, and the computer may be asleep or
/// back up by the time a stuck session frees.
fn handle_by(shared: &SharedControl, message: Message, deadline: Option<Instant>) -> isize {
    match message {
        Message::Suspend => {
            going_down(shared, PowerEvent::Sleep, SLEEP_WAIT, deadline);
            1
        }
        Message::Resume => {
            back_up(shared, "The computer woke");
            1
        }
        Message::QueryEndSession => 1,
        Message::EndSession {
            ending: true,
            logoff: false,
            close_app: true,
        } => {
            closing_app(shared);
            0
        }
        Message::EndSession {
            ending: true,
            logoff,
            ..
        } => {
            let event = if logoff {
                PowerEvent::Logoff
            } else {
                PowerEvent::Shutdown
            };
            going_down(shared, event, END_SESSION_WAIT, deadline);
            0
        }
        Message::EndSession { ending: false, .. } => {
            back_up(shared, "The shutdown was called off");
            0
        }
        Message::SessionLogoff => {
            going_down(shared, PowerEvent::Logoff, END_SESSION_WAIT, deadline);
            0
        }
        // The quit ends the stream ([`quits`]).
        Message::Close => 0,
    }
}

/// Ends the session for `event`, writes its summary, and waits at most
/// `wait` for the transport to send the goodbye, if there is one. With
/// `deadline`, only if the session can be had before it ([`handle_by`]).
fn going_down(
    shared: &SharedControl,
    event: PowerEvent,
    wait: Duration,
    deadline: Option<Instant>,
) {
    let started = Instant::now();
    let before = shared.power.count();
    let session = match deadline {
        None => Some(shared.session.lock()),
        Some(deadline) if started < deadline => shared.session.try_lock_until(deadline),
        Some(_) => None,
    };
    let Some(mut session) = session.filter(|_| deadline.is_none_or(|d| Instant::now() < d)) else {
        warn!(
            power = event.name(),
            "The computer is going down, and the iPad's session was busy until it stopped waiting; left as it was"
        );
        return;
    };
    let (down, told) = {
        let down = session.power_down(started, event);
        (down, session.power_goodbye_pending())
    };
    drop(session);
    let end = match down {
        PowerDown::Repeat => {
            debug!(
                power = event.name(),
                "Told again that the computer is going down"
            );
            return;
        }
        PowerDown::NoSession => {
            info!(
                power = event.name(),
                "The computer is going down; no iPad was streaming"
            );
            return;
        }
        PowerDown::Ended(end) => end,
    };
    info!(
        power = event.name(),
        told, "The computer is going down — ended the iPad's session"
    );
    // A PC that sleeps comes back with this process and its log writers;
    // one that shuts down or signs out may end it any moment now.
    let write = match event {
        PowerEvent::Sleep => Write::Log,
        PowerEvent::Shutdown | PowerEvent::Logoff => Write::Disk,
    };
    finish(
        shared,
        end,
        write,
        told,
        before,
        Waits::new(started, wait, deadline),
        event.name(),
    );
}

/// Restart Manager closes the app for an installer while the PC stays up:
/// the stream ends as on a quit, with the goodbye every iPad reads (connect
/// again, when an update hands over to its new copy), and the summary on
/// disk, since the process ends right after.
fn closing_app(shared: &SharedControl) {
    let started = Instant::now();
    let before = shared.power.count();
    let end = crate::diagnostics::end_stream(shared, crate::diagnostics::quit_stop(shared));
    let told = shared.session.lock().goodbye_pending();
    let Some(end) = end else {
        info!("Windows is closing the app for an installer; no iPad was streaming");
        return;
    };
    info!(
        told,
        "Windows is closing the app for an installer — ended the iPad's session"
    );
    finish(
        shared,
        end,
        Write::Disk,
        told,
        before,
        Waits::new(started, END_SESSION_WAIT, None),
        "close_app",
    );
}

/// Where an ended session's summary goes.
enum Write {
    /// Through the log, which outlives a sleep.
    Log,
    /// Straight to disk, on a thread of its own, waited for until
    /// [`SUMMARY_WAIT`] after the message came.
    Disk,
}

/// Both waits begin when handling starts, including time spent obtaining
/// the session lock. A logind job has a shorter, absolute deadline. Its
/// worker has to be ready to process cancellation and the next shutdown
/// even while the writer on its own thread is still waiting on disk.
struct Waits {
    started: Instant,
    goodbye: Instant,
    summary: Instant,
}

impl Waits {
    fn new(started: Instant, wait: Duration, deadline: Option<Instant>) -> Self {
        let end = |duration: Duration| {
            let until = started + duration;
            deadline.map_or(until, |limit| limit.min(until))
        };
        Self {
            started,
            goodbye: end(wait),
            summary: end(SUMMARY_WAIT),
        }
    }
}

/// Writes `end`'s summary and waits for the goodbye the transport was told
/// to send, each within its bound.
fn finish(
    shared: &SharedControl,
    end: SessionEnd,
    write: Write,
    told: bool,
    before: u64,
    waits: Waits,
    why: &'static str,
) {
    // Only a running transport, or the standby responder between two, can
    // send it.
    let sending = told && shared.power.sending();
    if sending {
        shared.power.wake();
    }
    let written = match write {
        Write::Log => {
            crate::diagnostics::log_session_end(&end, shared);
            None
        }
        Write::Disk => {
            let (done, written) = std::sync::mpsc::channel();
            let writer = shared.clone();
            let spawned = std::thread::Builder::new()
                .name("summary-now".into())
                .spawn(move || {
                    crate::diagnostics::log_session_end_now(&end, &writer);
                    let _ = done.send(());
                });
            spawned.ok().map(|_| written)
        }
    };
    if sending {
        while shared.power.count() == before {
            let left = waits.goodbye.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(Duration::from_millis(5)));
        }
        info!(
            power = why,
            sent = shared.power.count() != before,
            waited_ms = waits.started.elapsed().as_millis() as u64,
            "Goodbye before the computer goes down"
        );
    }
    if let Some(written) = written {
        let left = waits.summary.saturating_duration_since(Instant::now());
        if written.recv_timeout(left).is_err() {
            warn!(
                power = why,
                "The session summary did not reach the disk in time"
            );
        }
    }
}

fn back_up(shared: &SharedControl, why: &'static str) {
    shared.session.lock().power_up();
    #[cfg(windows)]
    {
        crate::discovery::network_changed();
    }
    info!("{why} — iPads may connect again");
}

/// Longest the sender of a message waits for it through [`Queue::hand`]:
/// logind's delay lock is held only this long, whatever the session does.
#[cfg(any(target_os = "linux", test))]
pub(crate) const RELEASE_WAIT: Duration = SLEEP_WAIT;

/// One message for [`Queue`], with when its sender stops waiting and how
/// to tell it that it was handled.
#[cfg(any(target_os = "linux", test))]
type Job = (Message, Instant, std::sync::mpsc::Sender<()>);

/// Acts on messages on a thread of its own, in the order they came, for a
/// sender that waits at most [`RELEASE_WAIT`] for each. One that the
/// computer is going down changes nothing unless it gets to the session in
/// that time ([`handle_by`]), so a stuck session neither holds the sender
/// nor changes anything after the sender stopped waiting.
#[cfg(any(target_os = "linux", test))]
pub(crate) struct Queue {
    jobs: std::sync::mpsc::Sender<Job>,
}

#[cfg(any(target_os = "linux", test))]
impl Queue {
    /// `None` when its thread can't start. The thread ends once the queue
    /// is dropped and what it holds is handled.
    pub(crate) fn start(shared: SharedControl) -> Option<Self> {
        let (jobs, queued) = std::sync::mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("power-messages".into())
            .spawn(move || {
                for (message, deadline, handled) in queued {
                    handle_by(&shared, message, Some(deadline));
                    let _ = handled.send(());
                }
            })
            .inspect_err(|error| warn!(%error, "Could not start handling power messages"))
            .ok()?;
        Some(Self { jobs })
    }

    /// Hands `message` over, and returns once it was handled, or after
    /// [`RELEASE_WAIT`].
    pub(crate) fn hand(&self, message: Message) {
        let deadline = Instant::now() + RELEASE_WAIT;
        let (handled, done) = std::sync::mpsc::channel();
        if self.jobs.send((message, deadline, handled)).is_err() {
            return;
        }
        if done
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .is_err()
        {
            warn!(
                ?message,
                "Stopped waiting for a power message to be handled"
            );
        }
    }
}

/// Starts listening for Windows' sleep, shutdown and sign-out messages, on a
/// hidden window of its own. `quit` is the app's quit path, taken on a
/// thread of its own after a message that [`quits`]; it runs once. Later
/// calls do nothing.
#[cfg(windows)]
pub fn watch(shared: SharedControl, quit: Box<dyn FnOnce() + Send>) {
    windows_impl::watch(shared, quit);
}

/// Starts listening for this Mac's sleep and wake. A sign-out and a shutdown
/// end the app as Cmd+Q does (`gui::AnalyzerApp::quitting_with`). Later calls
/// do nothing.
#[cfg(target_os = "macos")]
pub fn watch_this_mac(shared: SharedControl) {
    mac::watch(shared);
}

/// Keeps macOS from slowing the app down while a device is connected, as it
/// does with one whose window is hidden (App Nap). The screen and the Mac
/// still go to sleep as the user set them, as on Windows.
#[cfg(target_os = "macos")]
pub(crate) struct FullSpeed<Activity> {
    begin: fn() -> Activity,
    /// Ends when it is dropped.
    activity: Option<Activity>,
}

#[cfg(target_os = "macos")]
impl FullSpeed<mac::Activity> {
    pub fn new() -> Self {
        Self::with(mac::Activity::begin)
    }
}

#[cfg(target_os = "macos")]
impl<Activity> FullSpeed<Activity> {
    fn with(begin: fn() -> Activity) -> Self {
        Self {
            begin,
            activity: None,
        }
    }

    /// `connected`: a device is, now.
    pub fn follow(&mut self, connected: bool) {
        match (connected, &self.activity) {
            (true, None) => self.activity = Some((self.begin)()),
            (false, Some(_)) => self.activity = None,
            _ => {}
        }
    }
}

#[cfg(target_os = "macos")]
#[cfg(feature = "test-hooks")]
pub use mac::AT_FULL_SPEED;

/// Whether another user of this PC is in front while this one's programs run
/// on. False when Windows doesn't say.
#[cfg(windows)]
pub fn switched_away() -> bool {
    windows_impl::switched_away()
}

/// Whether this PC or Mac is locked: nobody it belongs to is at it.
#[cfg(windows)]
pub fn locked() -> bool {
    windows_impl::locked()
}

#[cfg(target_os = "macos")]
pub fn locked() -> bool {
    crate::input::mac::cg::screen_locked()
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn locked() -> bool {
    false
}

/// The hidden window's handle, once it exists, for tests that send it
/// messages as Windows would.
#[cfg(windows)]
pub fn window() -> Option<isize> {
    windows_impl::window()
}

/// macOS asks every app registered with IOKit before it sleeps, and waits up
/// to 30 seconds for each: the session ends and held input is released well
/// inside that, and the answer is always yes.
#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
    use std::ffi::c_void;
    use std::sync::OnceLock;

    use core_foundation::base::TCFType;
    use core_foundation::runloop::CFRunLoopSourceRef;
    use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop, CFRunLoopSource};
    use tracing::warn;

    use super::{handle, Message, SLEEP_WAIT};
    use crate::control::SharedControl;

    /// Work macOS must not slow down, until it is dropped.
    pub(crate) struct Activity(Retained<ProtocolObject<dyn NSObjectProtocol>>);

    /// Whether one is going on.
    #[cfg(feature = "test-hooks")]
    pub static AT_FULL_SPEED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    impl Activity {
        pub fn begin() -> Self {
            #[cfg(feature = "test-hooks")]
            AT_FULL_SPEED.store(true, std::sync::atomic::Ordering::SeqCst);
            let options = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep
                | NSActivityOptions::LatencyCritical;
            Self(
                NSProcessInfo::processInfo().beginActivityWithOptions_reason(
                    options,
                    &NSString::from_str("A device shows this Mac's screen"),
                ),
            )
        }
    }

    impl Drop for Activity {
        fn drop(&mut self) {
            #[cfg(feature = "test-hooks")]
            AT_FULL_SPEED.store(false, std::sync::atomic::Ordering::SeqCst);
            // SAFETY: what `begin` got, ended once.
            unsafe { NSProcessInfo::processInfo().endActivity(&self.0) };
        }
    }

    /// `IOKit/IOMessage.h`.
    const CAN_SYSTEM_SLEEP: u32 = 0xe000_0270;
    const SYSTEM_WILL_SLEEP: u32 = 0xe000_0280;
    const SYSTEM_HAS_POWERED_ON: u32 = 0xe000_0300;

    type Notify = extern "C" fn(*mut c_void, u32, u32, *mut c_void);

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IORegisterForSystemPower(
            refcon: *mut c_void,
            port: *mut *mut c_void,
            callback: Notify,
            notifier: *mut u32,
        ) -> u32;
        fn IONotificationPortGetRunLoopSource(port: *mut c_void) -> CFRunLoopSourceRef;
        fn IOAllowPowerChange(root: u32, id: isize) -> i32;
    }

    static SHARED: OnceLock<SharedControl> = OnceLock::new();
    static ROOT: OnceLock<u32> = OnceLock::new();

    pub(super) fn watch(shared: SharedControl) {
        if SHARED.set(shared).is_err() {
            return;
        }
        let started = std::thread::Builder::new()
            .name("power-watch".into())
            .spawn(run);
        if let Err(error) = started {
            warn!(%error, "Could not start watching for sleep");
        }
    }

    fn run() {
        let (mut port, mut notifier) = (std::ptr::null_mut(), 0);
        // SAFETY: both out-pointers are valid, and `notify` uses no refcon.
        let root = unsafe {
            IORegisterForSystemPower(std::ptr::null_mut(), &mut port, notify, &mut notifier)
        };
        if root == 0 || port.is_null() {
            warn!("Could not watch for sleep; the device isn't told when the Mac sleeps");
            return;
        }
        let _ = ROOT.set(root);
        // SAFETY: the port was just made; its source belongs to it, and
        // neither is ever released.
        unsafe {
            let source =
                CFRunLoopSource::wrap_under_get_rule(IONotificationPortGetRunLoopSource(port));
            CFRunLoop::get_current().add_source(&source, kCFRunLoopDefaultMode);
        }
        CFRunLoop::run_current();
    }

    extern "C" fn notify(_: *mut c_void, _: u32, message: u32, id: *mut c_void) {
        let Some(shared) = SHARED.get() else { return };
        // A sleep that waits for no answer would come 30 seconds late.
        if told(shared, message) {
            if let Some(&root) = ROOT.get() {
                // SAFETY: the id of the message being answered.
                unsafe { IOAllowPowerChange(root, id as isize) };
            }
        }
    }

    /// Acts on one message; whether macOS waits for an answer to it.
    fn told(shared: &SharedControl, message: u32) -> bool {
        match message {
            SYSTEM_WILL_SLEEP => {
                shared.input.release_for_sleep(SLEEP_WAIT);
                handle(shared, Message::Suspend);
                true
            }
            CAN_SYSTEM_SLEEP => true,
            SYSTEM_HAS_POWERED_ON => {
                handle(shared, Message::Resume);
                false
            }
            _ => false,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::input::{CaptureGeometry, InputThread, Sink};
        use eternal_wire::v2::control::InputEvent;
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::Arc;
        use std::time::Instant;

        /// Counts how often everything held was released.
        struct Releases(Arc<AtomicU32>);

        impl Sink for Releases {
            fn relay(&mut self, _: u32, _: &InputEvent, _: CaptureGeometry, _: bool) {}
            fn reset(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            fn keep_alive(&mut self, _: Option<CaptureGeometry>) {}
            fn pen_available(&self) -> bool {
                false
            }
            fn spaced_until(&self) -> Option<Instant> {
                None
            }
            fn tick_needed(&self) -> bool {
                false
            }
        }

        #[test]
        fn a_mac_runs_at_full_speed_only_while_a_device_is_connected() {
            static RUNNING: AtomicU32 = AtomicU32::new(0);
            struct Counted;
            impl Drop for Counted {
                fn drop(&mut self) {
                    RUNNING.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let mut speed = super::super::FullSpeed::with(|| {
                RUNNING.fetch_add(1, Ordering::SeqCst);
                Counted
            });
            for connected in [false, true, true, false, false, true] {
                speed.follow(connected);
                let running = RUNNING.load(Ordering::SeqCst);
                assert_eq!(running, u32::from(connected));
            }
            // The display and the Mac may go to sleep all the same.
            let begun = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep;
            assert!(!begun.intersects(
                NSActivityOptions::IdleDisplaySleepDisabled
                    | NSActivityOptions::IdleSystemSleepDisabled
            ));
        }

        #[test]
        fn a_mac_that_sleeps_ends_the_session_and_takes_clients_after_it_woke() {
            let released = Arc::new(AtomicU32::new(0));
            let sink = Releases(Arc::clone(&released));
            let mut shared = SharedControl::new(0, 1_000_000);
            shared.input = Arc::new(InputThread::with_fake(move || sink));
            let connect = |shared: &SharedControl| {
                crate::capture::mac_screen::tests::connect(shared, 1, (640, 480));
            };
            connect(&shared);

            // The idle check alone changes nothing.
            assert!(told(&shared, CAN_SYSTEM_SLEEP));
            assert!(shared.client_connected());
            assert_eq!(released.load(Ordering::SeqCst), 0);

            assert!(told(&shared, SYSTEM_WILL_SLEEP));
            assert!(!shared.client_connected());
            assert_eq!(released.load(Ordering::SeqCst), 1);

            assert!(!told(&shared, SYSTEM_HAS_POWERED_ON));
            connect(&shared);
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Mutex, OnceLock};

    use windows::core::w;
    use windows::Win32::Foundation::{HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Power::RegisterSuspendResumeNotification;
    use windows::Win32::System::RemoteDesktop::{
        WTSActive, WTSDisconnected, WTSFreeMemory, WTSQuerySessionInformationW,
        WTSRegisterSessionNotification, WTSSessionInfoEx, NOTIFY_FOR_THIS_SESSION, WTSINFOEXW,
        WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION,
        WTS_SESSIONSTATE_UNLOCK,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
        TranslateMessage, DEVICE_NOTIFY_WINDOW_HANDLE, ENDSESSION_CLOSEAPP, ENDSESSION_LOGOFF, MSG,
        PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, WINDOW_EX_STYLE,
        WINDOW_STYLE, WM_CLOSE, WM_ENDSESSION, WM_POWERBROADCAST, WM_QUERYENDSESSION,
        WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_SESSION_LOGOFF,
    };

    use super::Message;
    use crate::control::SharedControl;

    static SHARED: OnceLock<SharedControl> = OnceLock::new();
    static WINDOW: AtomicIsize = AtomicIsize::new(0);
    /// The app's quit path, until a message takes it.
    #[allow(clippy::type_complexity)]
    static QUIT: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

    pub(super) fn watch(shared: SharedControl, quit: Box<dyn FnOnce() + Send>) {
        if SHARED.set(shared).is_err() {
            return;
        }
        *QUIT.lock().unwrap_or_else(|e| e.into_inner()) = Some(quit);
        let started = std::thread::Builder::new()
            .name("power-watch".into())
            .spawn(|| {
                if let Err(error) = unsafe { run() } {
                    tracing::warn!(
                        %error,
                        "Could not watch for sleep and shutdown; the iPad isn't told when the PC goes down"
                    );
                }
            });
        if let Err(error) = started {
            tracing::warn!(%error, "Could not start watching for sleep and shutdown");
        }
    }

    /// Also while another user of this PC is in front, and whenever Windows
    /// doesn't say.
    pub(super) fn locked() -> bool {
        session().is_none_or(|(state, flags)| nobody_there(state, flags))
    }

    /// Whether this user's session is in front, and is locked.
    fn session() -> Option<(WTS_CONNECTSTATE_CLASS, i32)> {
        let mut info = windows::core::PWSTR::null();
        let mut len = 0;
        // SAFETY: Windows allocates `info`, at least as long as the structure
        // for this class when `len` says so, and it's freed once.
        unsafe {
            let asked = WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                WTS_CURRENT_SESSION,
                WTSSessionInfoEx,
                &mut info,
                &mut len,
            );
            if asked.is_err() || info.is_null() {
                return None;
            }
            let ex = info.0.cast::<WTSINFOEXW>();
            let level_1 = len as usize >= size_of::<WTSINFOEXW>() && (*ex).Level == 1;
            let session = level_1.then(|| {
                let session = (*ex).Data.WTSInfoExLevel1;
                (session.SessionState, session.SessionFlags)
            });
            WTSFreeMemory(info.0.cast());
            session
        }
    }

    /// Another user of this PC is in front, and this one's programs go on.
    pub(super) fn switched_away() -> bool {
        session().is_some_and(|(state, _)| elsewhere(state))
    }

    fn elsewhere(state: WTS_CONNECTSTATE_CLASS) -> bool {
        state == WTSDisconnected
    }

    fn nobody_there(state: WTS_CONNECTSTATE_CLASS, flags: i32) -> bool {
        state != WTSActive || flags != WTS_SESSIONSTATE_UNLOCK as i32
    }

    pub(super) fn window() -> Option<isize> {
        Some(WINDOW.load(Ordering::SeqCst)).filter(|&hwnd| hwnd != 0)
    }

    unsafe fn run() -> windows::core::Result<()> {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("EternalMonitorPowerWatch");
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&window_class);
        // A hidden top-level window: Windows sends the end-of-session
        // messages to top-level windows only, never to message-only ones.
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("EternalMonitor power"),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            instance,
            None,
        )?;
        // Sleep on a modern-standby PC reaches only registered windows.
        if let Err(error) =
            RegisterSuspendResumeNotification(HANDLE(hwnd.0), DEVICE_NOTIFY_WINDOW_HANDLE)
        {
            tracing::warn!(%error, "Could not register for sleep notices");
        }
        if let Err(error) = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) {
            tracing::warn!(%error, "Could not register for sign-out notices");
        }
        WINDOW.store(hwnd.0 as isize, Ordering::SeqCst);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        Ok(())
    }

    /// The message Windows sent, if it is one of those [`super::handle`] acts on.
    fn message(kind: u32, wparam: usize, lparam: isize) -> Option<Message> {
        Some(match kind {
            WM_POWERBROADCAST => match wparam as u32 {
                PBT_APMSUSPEND => Message::Suspend,
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND => Message::Resume,
                _ => return None,
            },
            WM_QUERYENDSESSION => Message::QueryEndSession,
            WM_ENDSESSION => Message::EndSession {
                ending: wparam != 0,
                logoff: lparam as u32 & ENDSESSION_LOGOFF != 0,
                close_app: lparam as u32 & ENDSESSION_CLOSEAPP != 0,
            },
            WM_WTSSESSION_CHANGE if wparam as u32 == WTS_SESSION_LOGOFF => Message::SessionLogoff,
            WM_CLOSE => Message::Close,
            _ => return None,
        })
    }

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        kind: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match (message(kind, wparam.0, lparam.0), SHARED.get()) {
            (Some(message), Some(shared)) => {
                let answer = super::handle(shared, message);
                if super::quits(message) {
                    quit(message);
                }
                LRESULT(answer)
            }
            _ => DefWindowProcW(hwnd, kind, wparam, lparam),
        }
    }

    /// Takes the app's quit path on a thread of its own, so the window
    /// answers Windows at once; the first time only. The window is never
    /// destroyed here: until the process ends, it still hears Windows.
    fn quit(message: Message) {
        let Some(quit) = QUIT.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            tracing::debug!(?message, "Windows asked again for the app to close");
            return;
        };
        tracing::info!(?message, "Windows asked the app to close — quitting");
        if let Err(error) = std::thread::Builder::new()
            .name("power-quit".into())
            .spawn(quit)
        {
            tracing::warn!(%error, "Could not start quitting for Windows");
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::RemoteDesktop::{WTSConnected, WTS_SESSIONSTATE_LOCK};
        use windows::Win32::UI::WindowsAndMessaging::ENDSESSION_CRITICAL;

        #[test]
        fn only_another_user_in_front_is_somebody_elsewhere() {
            assert!(elsewhere(WTSDisconnected));
            assert!(!elsewhere(WTSActive), "locked or not");
            assert!(!elsewhere(WTSConnected), "nobody signed in yet");
        }

        #[test]
        fn somebody_is_there_only_in_front_of_an_unlocked_session() {
            let unlocked = WTS_SESSIONSTATE_UNLOCK as i32;
            assert!(!nobody_there(WTSActive, unlocked));
            assert!(nobody_there(WTSActive, WTS_SESSIONSTATE_LOCK as i32));
            assert!(nobody_there(WTSActive, -1), "Windows doesn't say");
            assert!(nobody_there(WTSDisconnected, unlocked), "another user is");
        }

        #[test]
        fn window_messages_map_to_what_windows_means() {
            let cases = [
                (
                    WM_POWERBROADCAST,
                    PBT_APMSUSPEND as usize,
                    0,
                    Some(Message::Suspend),
                ),
                (
                    WM_POWERBROADCAST,
                    PBT_APMRESUMEAUTOMATIC as usize,
                    0,
                    Some(Message::Resume),
                ),
                (
                    WM_POWERBROADCAST,
                    PBT_APMRESUMESUSPEND as usize,
                    0,
                    Some(Message::Resume),
                ),
                // A power setting change is someone else's business.
                (WM_POWERBROADCAST, 0x8013, 0, None),
                (WM_QUERYENDSESSION, 0, 0, Some(Message::QueryEndSession)),
                (
                    WM_ENDSESSION,
                    1,
                    0,
                    Some(Message::EndSession {
                        ending: true,
                        logoff: false,
                        close_app: false,
                    }),
                ),
                // Restart Manager closing the app for an installer, also
                // when it must.
                (
                    WM_ENDSESSION,
                    1,
                    ENDSESSION_CLOSEAPP as isize,
                    Some(Message::EndSession {
                        ending: true,
                        logoff: false,
                        close_app: true,
                    }),
                ),
                (
                    WM_ENDSESSION,
                    1,
                    (ENDSESSION_CLOSEAPP | ENDSESSION_CRITICAL) as i32 as isize,
                    Some(Message::EndSession {
                        ending: true,
                        logoff: false,
                        close_app: true,
                    }),
                ),
                (WM_CLOSE, 0, 0, Some(Message::Close)),
                (
                    WM_ENDSESSION,
                    1,
                    ENDSESSION_LOGOFF as i32 as isize,
                    Some(Message::EndSession {
                        ending: true,
                        logoff: true,
                        close_app: false,
                    }),
                ),
                (
                    WM_ENDSESSION,
                    0,
                    0,
                    Some(Message::EndSession {
                        ending: false,
                        logoff: false,
                        close_app: false,
                    }),
                ),
                (
                    WM_WTSSESSION_CHANGE,
                    WTS_SESSION_LOGOFF as usize,
                    1,
                    Some(Message::SessionLogoff),
                ),
                // A lock is not the PC going down.
                (WM_WTSSESSION_CHANGE, 7, 1, None),
            ];
            for (kind, wparam, lparam, expected) in cases {
                assert_eq!(
                    message(kind, wparam, lparam),
                    expected,
                    "{kind:#x} {wparam:#x}"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether a sleep was taken in, as a later one shows.
    fn went_down(shared: &SharedControl) -> bool {
        let repeat = shared
            .session
            .lock()
            .power_down(Instant::now(), PowerEvent::Sleep);
        matches!(repeat, PowerDown::Repeat)
    }

    /// The session is held past the sender's wait: the sender goes on in
    /// time, and the sleep, handled once the session frees, changes
    /// nothing.
    #[test]
    fn a_stuck_session_neither_holds_the_sender_nor_changes_late() {
        let shared = SharedControl::new(0, 1_000_000);
        let queue = Queue::start(shared.clone()).unwrap();
        let held = shared.session.lock();
        let started = Instant::now();
        queue.hand(Message::Suspend);
        let waited = started.elapsed();
        assert!(waited >= RELEASE_WAIT, "{waited:?}");
        assert!(
            waited < RELEASE_WAIT + Duration::from_millis(200),
            "{waited:?}"
        );
        drop(held);
        // In order: once this is handled, so is the sleep.
        queue.hand(Message::QueryEndSession);
        assert!(!went_down(&shared), "nothing changed late");
    }

    /// A session that frees inside the wait takes the sleep in, and the
    /// sender waits only that long.
    #[test]
    fn a_session_that_frees_in_time_takes_the_sleep() {
        let shared = SharedControl::new(0, 1_000_000);
        let queue = Queue::start(shared.clone()).unwrap();
        let (locked, held) = std::sync::mpsc::channel();
        let holder = {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let session = shared.session.lock();
                locked.send(Instant::now()).unwrap();
                std::thread::sleep(Duration::from_millis(100));
                drop(session);
            })
        };
        let locked_at = held.recv().unwrap();
        let started = Instant::now();
        queue.hand(Message::Suspend);
        let waited = started.elapsed();
        let held_for = locked_at.elapsed();
        holder.join().unwrap();
        assert!(held_for >= Duration::from_millis(100), "{held_for:?}");
        assert!(waited < RELEASE_WAIT, "{waited:?}");
        assert!(went_down(&shared));
    }

    /// A message that waited in the queue past its sender's wait finds the
    /// session free, and still changes nothing.
    #[test]
    fn a_message_handled_after_its_wait_changes_nothing() {
        let shared = SharedControl::new(0, 1_000_000);
        handle_by(&shared, Message::Suspend, Some(Instant::now()));
        assert!(!went_down(&shared));
        handle_by(&shared, Message::Suspend, None);
        assert!(went_down(&shared));
    }

    #[test]
    fn loginds_deadline_bounds_the_worker_even_if_the_summary_is_still_writing() {
        let start = Instant::now();
        let deadline = start + RELEASE_WAIT;
        let late = Waits::new(
            start + Duration::from_millis(400),
            END_SESSION_WAIT,
            Some(deadline),
        );
        assert_eq!(late.goodbye, deadline);
        assert_eq!(late.summary, deadline);
        let normal = Waits::new(start, END_SESSION_WAIT, None);
        assert_eq!(normal.goodbye, start + END_SESSION_WAIT);
        assert_eq!(normal.summary, start + SUMMARY_WAIT);
    }

    /// Only a loop that will send it is waited for.
    #[test]
    fn a_goodbye_is_waited_for_while_a_sender_runs() {
        let signal = Signal::default();
        assert!(!signal.sending());
        let transport = signal.sender();
        let standby = signal.sender();
        drop(transport);
        assert!(signal.sending(), "the standby responder sends it");
        drop(standby);
        assert!(!signal.sending());
    }

    #[test]
    fn power_source_text_from_windows_status() {
        assert_eq!(power_source_text(Some(1)), "ac");
        assert_eq!(power_source_text(Some(0)), "battery");
        assert_eq!(power_source_text(Some(255)), "unknown");
        assert_eq!(power_source_text(None), "unknown");
    }

    /// Only an installer closing the app, or a WM_CLOSE, quits it; the PC
    /// going down, or a sign-out, leaves that to Windows.
    #[test]
    fn closing_the_app_quits_it_and_the_pc_going_down_does_not() {
        let end = |ending, logoff, close_app| Message::EndSession {
            ending,
            logoff,
            close_app,
        };
        assert!(quits(Message::Close));
        assert!(quits(end(true, false, true)));
        for message in [
            end(true, false, false),
            end(true, true, false),
            end(true, true, true),
            end(false, false, true),
            Message::Suspend,
            Message::Resume,
            Message::QueryEndSession,
            Message::SessionLogoff,
        ] {
            assert!(!quits(message), "{message:?}");
        }
    }
}
