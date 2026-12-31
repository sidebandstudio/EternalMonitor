//! iPad microphone over the same sealed v3 connection as the screen.
//! Only the audio worker writes to the virtual device, and one short-lived thread
//! at a time looks for its device. Never block the transport on a sound driver
//! or let old samples spill into a new session.
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(any(windows, target_os = "linux"))]
use eternal_wire::microphone as wire;
use eternal_wire::microphone::Message;
use parking_lot::{Condvar, Mutex};

#[cfg(any(windows, target_os = "linux"))]
use crate::control::SharedControl;
use crate::mic_output::{CheckResult, Found, Meter, OutputGate, Problem};
#[cfg(any(windows, target_os = "linux"))]
use crate::mic_output::{MicOutput, MAX_AGE};

/// A check that takes longer counts as failed until its driver answers.
const OUTPUT_LIMIT: Duration = Duration::from_secs(3);
/// A sound driver can take longer to enumerate devices than to play audio.
const CHECK_LIMIT: Duration = Duration::from_secs(10);
const CHECK_AGAIN: Duration = Duration::from_secs(30);
/// How long a new session trusts what was found for an earlier one.
const CHECK_LASTS: Duration = Duration::from_secs(60);
/// A device stops by itself this long after the last offer it took.
const LEASE: Duration = Duration::from_secs(3);
/// The worker measures a hundred times a second. Older levels are over.
const METER_LASTS: Duration = Duration::from_millis(600);

#[derive(Default)]
pub(crate) struct Receiver {
    state: Mutex<State>,
    wake: Condvar,
    #[cfg(target_os = "linux")]
    source: crate::mic_output::LinuxSource,
}

/// What the last look for the virtual microphone found.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Endpoint {
    #[default]
    Unknown,
    /// Without the optional runtime nothing is offered or shown.
    NotInstalled,
    Missing(Problem),
    Ready,
}

#[derive(Default)]
struct State {
    /// The session that may carry the microphone now: none during a hold.
    session: Option<u32>,
    /// The last one that could, also during a hold.
    known: Option<u32>,
    /// The session whose device said that it can send a microphone.
    #[cfg(any(windows, target_os = "linux"))]
    capable: Option<u32>,
    endpoint: Endpoint,
    checked: Option<Instant>,
    checking: Option<Instant>,
    paused: bool,
    /// Stopped here, until the device's STOP or a quiet lease: when that was,
    /// or when the device was last heard sending since. Only the device can
    /// start again.
    stopping: Option<Instant>,
    /// Stop and Pause belong to the user's connection, even if it changes
    /// transport before its next offer. Include this count in every offer.
    pc_stops: u32,
    /// Silences this PC alone, also in later sessions. The device keeps
    /// sending, and nothing of it is kept.
    muted: bool,
    failed: bool,
    /// The output failed while the device was sharing, and nobody stopped it.
    cut_off: bool,
    /// The desktop sound settings mute the virtual microphone.
    endpoint_muted: bool,
    last_offer: Option<Instant>,
    /// The newest PCM or STOP of a session, by its sealed record's counter.
    newest: Option<(u32, u64)>,
    last_audio: Option<Instant>,
    worker: bool,
    /// Calls into the audio driver, including closing a previous stream, may block.
    in_driver: Option<Instant>,
    /// Only the callback can confirm that the driver pulled audio.
    playback: Option<(Arc<OutputGate>, Instant)>,
    epoch: u64,
    live: bool,
    meter: Option<(Instant, Meter)>,
    frames: VecDeque<(Instant, Vec<u8>)>,
}

impl State {
    fn stop(&mut self) {
        if self.live {
            tracing::info!("iPad microphone stopped");
        }
        self.last_audio = None;
        self.silence();
    }

    /// Ends the output at once, even while its driver is stuck.
    fn silence(&mut self) {
        if let Some((gate, _)) = self.playback.take() {
            gate.stop();
        }
        self.live = false;
        self.meter = None;
        self.frames.clear();
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Ends what the device sends, and not only the output.
    fn stop_sharing(&mut self, now: Instant) {
        self.pc_stops = self.pc_stops.wrapping_add(1);
        if self.last_audio.is_some() {
            self.stopping = Some(now);
        }
        self.stop();
        self.last_offer = None;
    }

    fn fail(&mut self) {
        self.cut_off |= self.last_audio.is_some();
        self.stop();
        self.failed = true;
        self.last_offer = None;
    }

    fn lose(&mut self, problem: Problem) {
        self.cut_off |= self.last_audio.is_some();
        self.stop();
        self.endpoint = Endpoint::Missing(problem);
        self.last_offer = None;
    }

    /// Keeps the reason visible until a new check says otherwise.
    fn try_again(&mut self) {
        if self.failed {
            self.endpoint = Endpoint::Missing(Problem::Driver);
        }
        if matches!(self.endpoint, Endpoint::Missing(_)) {
            self.checked = None;
        }
        self.failed = false;
    }

    fn output_blocked(&self, now: Instant) -> bool {
        self.in_driver
            .is_some_and(|since| now.duration_since(since) > OUTPUT_LIMIT)
    }

    fn check_blocked(&self, now: Instant) -> bool {
        self.checking
            .is_some_and(|since| now.duration_since(since) > CHECK_LIMIT)
    }

    fn watch_output(&mut self, now: Instant) {
        let silent = self.playback.as_mut().is_some_and(|(gate, last)| {
            if gate.progressed() {
                *last = now;
                if !self.live {
                    tracing::info!("iPad microphone receiving on private screen");
                    self.live = true;
                }
            }
            now.duration_since(*last) > OUTPUT_LIMIT
        });
        if (self.output_blocked(now) || silent) && !self.failed {
            tracing::warn!("The virtual microphone stopped responding");
            self.fail();
        }
    }

    fn follow(&mut self, session: Option<u32>, now: Instant) -> Option<bool> {
        if self.session != session {
            self.stop();
            self.session = session;
            self.last_offer = None;
        }
        let session = session?;
        // The same session after a hold keeps its order, its failure and a
        // Stop that the device may not have heard yet.
        if self.known != Some(session) {
            self.known = Some(session);
            self.stopping = None;
            self.failed = false;
            self.cut_off = false;
            let fresh = |at| now.duration_since(at) < CHECK_LASTS;
            if self.endpoint != Endpoint::Ready || !self.checked.is_some_and(fresh) {
                self.endpoint = Endpoint::Unknown;
            }
        }
        self.watch_output(now);
        if self
            .last_audio
            .is_some_and(|t| now.duration_since(t) > Duration::from_secs(1))
        {
            self.stop();
        }
        // Its STOP was lost, but it has stopped sending without an offer.
        if self
            .stopping
            .is_some_and(|last| now.saturating_duration_since(last) >= LEASE)
        {
            self.stopping = None;
            self.last_offer = None;
        }
        if matches!(self.endpoint, Endpoint::Unknown | Endpoint::NotInstalled)
            || self
                .last_offer
                .is_some_and(|t| now.duration_since(t) < Duration::from_millis(800))
        {
            return None;
        }
        self.last_offer = Some(now);
        Some(self.takes_audio())
    }

    fn takes_audio(&self) -> bool {
        self.endpoint == Endpoint::Ready && !self.paused && !self.failed && self.stopping.is_none()
    }

    /// Whether to look for the virtual microphone now. Never twice at once,
    /// even when a driver hangs.
    fn starts_check(&mut self, now: Instant) -> bool {
        if self.checking.is_some() {
            if self.check_blocked(now) && !matches!(self.endpoint, Endpoint::Missing(_)) {
                tracing::warn!("The virtual microphone's driver doesn't answer");
                self.lose(Problem::Driver);
            }
            return false;
        }
        let due = self.session.is_some()
            && !self.worker
            && match self.endpoint {
                Endpoint::Unknown => true,
                Endpoint::Ready => self
                    .checked
                    .is_none_or(|at| now.duration_since(at) >= CHECK_LASTS),
                Endpoint::NotInstalled | Endpoint::Missing(_) => self
                    .checked
                    .is_none_or(|at| now.duration_since(at) >= CHECK_AGAIN),
            };
        if due {
            self.checking = Some(now);
        }
        due
    }

    fn found(&mut self, result: CheckResult, now: Instant) {
        self.checking = None;
        self.checked = Some(now);
        self.endpoint_muted = matches!(result, Ok(Found::Muted));
        let endpoint = match result {
            Ok(Found::Ready | Found::Muted) => Endpoint::Ready,
            Ok(Found::Nothing) => Endpoint::NotInstalled,
            Err((problem, error)) => {
                if self.endpoint != Endpoint::Missing(problem) {
                    tracing::warn!(%error, "Virtual microphone unavailable");
                    self.lose(problem);
                }
                return;
            }
        };
        if self.endpoint != endpoint {
            self.stop();
            self.endpoint = endpoint;
            self.cut_off = false;
            self.last_offer = None;
        }
    }

    /// `counter` is the sealed record's: records arrive out of order, and the
    /// sender numbers them in the order it sent them. What is older than the
    /// newest PCM or STOP belongs to audio that is over: samples don't start
    /// it again after a STOP, and a STOP doesn't end what was shared since.
    fn accept(&mut self, id: u32, counter: u64, message: Message<'_>, now: Instant) -> bool {
        if self.session.is_some_and(|session| session != id) {
            return false;
        }
        if self
            .newest
            .is_some_and(|(session, newest)| session == id && counter <= newest)
        {
            return false;
        }
        // Also while on hold or paused, so that nothing from then counts later.
        self.newest = Some((id, counter));
        if self.known == Some(id) {
            if let Some(last) = &mut self.stopping {
                *last = now;
                if message == Message::Stop {
                    // It can be offered again: its counter keeps out all
                    // that was sent before, and it doesn't start by itself.
                    self.stopping = None;
                    self.last_offer = None;
                }
            }
        }
        if self.session != Some(id) || !self.takes_audio() {
            return false;
        }
        let Message::Samples(_, pcm) = message else {
            self.stop();
            return false;
        };
        self.last_audio = Some(now);
        self.cut_off = false;
        // An idle recheck and playback share the same device. Keep
        // tracking this share (including Stop), but start
        // the output and its watchdog only with fresh PCM after the check.
        if self.muted || self.checking.is_some() {
            return false;
        }
        self.playback
            .get_or_insert_with(|| (Arc::new(OutputGate::default()), now));
        if self.frames.len() == 16 {
            self.frames.pop_front();
        }
        self.frames.push_back((now, pcm.to_vec()));
        true
    }
}

/// Polled on the transport's liveness tick. No offer to an unsealed,
/// buttons-only or held session, or to a device that didn't say it can send a
/// microphone. Camera rights alone never start capture.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn follow(shared: &SharedControl) {
    let id = {
        let session = shared.session.lock();
        session
            .v3_session_id()
            .filter(|_| !shared.tablet_mode && !session.on_hold() && !session.only_deck())
    };
    let route = id
        .filter(|id| shared.microphone.state.lock().capable == Some(*id))
        .filter(|_| shared.capture_block.lock().is_none())
        .and_then(|id| crate::transport::camera::way(shared, id).map(|(_, send)| (id, send)));
    let now = Instant::now();
    let (offer, check) = {
        let mut state = shared.microphone.state.lock();
        let offer = state
            .follow(route.as_ref().map(|r| r.0), now)
            .map(|available| wire::offer(available, state.pc_stops));
        (offer, state.starts_check(now))
    };
    if check {
        shared.microphone.check();
    }
    if let (Some((_, send)), Some(body)) = (route, offer) {
        send(wire::OFFER, &body);
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Status {
    Ready,
    /// Audio arrives, and the output hasn't played any of it yet.
    Starting,
    Live,
    Muted,
    Paused,
    Failed(Problem),
}

/// What is known of the virtual microphone, with or without a device.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Device {
    NotInstalled,
    Missing(Problem),
    Ready,
    /// The desktop mutes it, so programs hear nothing.
    Muted,
}

/// All that the window shows, from one moment.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct View {
    /// None without a device that may share here.
    pub(crate) status: Option<Status>,
    /// The device is sharing, or was until the output failed.
    pub(crate) on_home: bool,
    pub(crate) device: Option<Device>,
    pub(crate) checking: bool,
    /// The driver's call has not returned. A second attempt would queue behind it.
    pub(crate) stalled: bool,
    /// Nothing uses the output or looks for it already.
    pub(crate) can_check: bool,
    pub(crate) meter: Option<Meter>,
}

impl State {
    fn status(&self) -> Option<Status> {
        self.session?;
        Some(match self.endpoint {
            Endpoint::Unknown | Endpoint::NotInstalled => return None,
            Endpoint::Missing(problem) => Status::Failed(problem),
            Endpoint::Ready if self.failed => Status::Failed(Problem::Driver),
            Endpoint::Ready if self.paused => Status::Paused,
            Endpoint::Ready if self.muted => Status::Muted,
            Endpoint::Ready if self.live => Status::Live,
            Endpoint::Ready if self.last_audio.is_some() => Status::Starting,
            Endpoint::Ready => Status::Ready,
        })
    }

    fn view(&self, now: Instant) -> View {
        let status = self.status();
        let failed = matches!(status, Some(Status::Failed(_)));
        View {
            status,
            on_home: status.is_some() && (self.last_audio.is_some() || failed && self.cut_off),
            device: match self.endpoint {
                Endpoint::Unknown => None,
                Endpoint::NotInstalled => Some(Device::NotInstalled),
                Endpoint::Missing(problem) => Some(Device::Missing(problem)),
                Endpoint::Ready if self.failed => Some(Device::Missing(Problem::Driver)),
                Endpoint::Ready if self.endpoint_muted => Some(Device::Muted),
                Endpoint::Ready => Some(Device::Ready),
            },
            checking: self.checking.is_some() && !self.check_blocked(now),
            stalled: self.check_blocked(now) || self.output_blocked(now),
            can_check: self.checking.is_none() && !self.worker,
            meter: self
                .meter
                .filter(|(at, _)| now.saturating_duration_since(*at) < METER_LASTS)
                .map(|(_, meter)| meter),
        }
    }

    /// Whether to look for the virtual microphone because someone asked.
    fn starts_check_now(&mut self, now: Instant) -> bool {
        let free = self.checking.is_none() && !self.worker;
        if free {
            self.try_again();
            self.checking = Some(now);
        }
        free
    }

    /// Only for what can be heard now, or to end a mute.
    fn toggle_mute(&mut self) {
        let listens = matches!(
            self.status(),
            Some(Status::Starting | Status::Live | Status::Muted)
        );
        if listens {
            self.silence();
            self.muted = !self.muted;
        }
    }
}

impl Receiver {
    #[cfg(test)]
    pub(crate) fn status(&self) -> Option<Status> {
        self.state.lock().status()
    }

    pub(crate) fn view(&self) -> View {
        self.state.lock().view(Instant::now())
    }

    /// Silences this PC or lets it hear again. The device isn't asked to do
    /// anything, and goes on sharing.
    pub(crate) fn toggle_mute(&self) {
        self.state.lock().toggle_mute();
        self.wake.notify_one();
    }

    /// Ends what is shared now. The device can share again, by hand.
    pub(crate) fn stop_sharing(&self) {
        self.state.lock().stop_sharing(Instant::now());
        self.wake.notify_one();
    }

    /// Ends what is shared now, and lets no device share until this is undone.
    pub(crate) fn set_paused(&self, paused: bool) {
        let mut s = self.state.lock();
        if paused && !s.paused {
            s.stop_sharing(Instant::now());
        }
        s.last_offer = None;
        s.paused = paused;
        s.try_again();
        self.wake.notify_one();
    }

    /// Looks for the virtual microphone again. A pause stays.
    pub(crate) fn try_again(&self) {
        let mut s = self.state.lock();
        s.try_again();
        s.last_offer = None;
    }
}

#[cfg(any(windows, target_os = "linux"))]
impl Receiver {
    /// Looks for the virtual microphone, on a thread of its own.
    fn check(self: &Arc<Self>) {
        let receiver = self.clone();
        let started = std::thread::Builder::new()
            .name("ipad-microphone-check".into())
            .spawn(move || {
                #[cfg(windows)]
                let result = MicOutput::check();
                #[cfg(target_os = "linux")]
                let result = receiver.source.check();
                receiver.state.lock().found(result, Instant::now());
            });
        if let Err(error) = started {
            let result = Err((Problem::Driver, error.to_string()));
            self.state.lock().found(result, Instant::now());
        }
    }

    /// The same, because someone asked. Plays nothing.
    pub(crate) fn check_now(self: &Arc<Self>) {
        if self.state.lock().starts_check_now(Instant::now()) {
            self.check();
        }
    }

    /// As if a check had just found the virtual microphone.
    #[cfg(test)]
    pub(crate) fn pretend_ready(&self) {
        self.state.lock().found(Ok(Found::Ready), Instant::now());
    }

    pub(crate) fn hear(self: &Arc<Self>, id: u32, counter: u64, kind: u8, body: &[u8]) {
        let Some(message) = wire::parse(kind, body) else {
            return;
        };
        let mut s = self.state.lock();
        if message == Message::Capable {
            s.capable = Some(id);
            return;
        }
        let accepted = s.accept(id, counter, message, Instant::now());
        self.wake.notify_one();
        if !accepted || s.worker {
            return;
        }
        let receiver = self.clone();
        s.worker = true;
        if std::thread::Builder::new()
            .name("ipad-microphone".into())
            .spawn(move || receiver.run())
            .is_err()
        {
            s.worker = false;
            s.fail();
        }
    }

    fn run(&self) {
        let mut output: Option<MicOutput> = None;
        let mut epoch = 0;
        loop {
            let mut s = self.state.lock();
            if epoch != s.epoch {
                epoch = s.epoch;
                s.in_driver = Some(Instant::now());
                drop(s);
                output = None;
                self.state.lock().in_driver = None;
                continue;
            }
            // The change of epoch has closed the output. While muted nothing
            // is queued, and the transport's tick notices when audio ends.
            if s.muted {
                s.worker = false;
                return;
            }
            let Some((at, pcm)) = s.frames.pop_front() else {
                if s.last_audio
                    .is_none_or(|at| at.elapsed() > Duration::from_secs(1))
                {
                    s.stop();
                    s.in_driver = Some(Instant::now());
                    drop(s);
                    drop(output.take());
                    let mut s = self.state.lock();
                    s.in_driver = None;
                    if !s.frames.is_empty() {
                        continue;
                    }
                    s.worker = false;
                    return;
                }
                self.wake.wait_for(&mut s, Duration::from_millis(100));
                continue;
            };
            if at.elapsed() > MAX_AGE {
                continue;
            }
            let Some((gate, _)) = &s.playback else {
                continue;
            };
            let gate = gate.clone();
            s.in_driver = Some(Instant::now());
            drop(s);
            let result = (|| {
                if output.is_none() {
                    #[cfg(windows)]
                    let opened = MicOutput::open(gate)?;
                    #[cfg(target_os = "linux")]
                    let opened = self.source.open(gate)?;
                    output = Some(opened);
                }
                if self.state.lock().epoch != epoch || at.elapsed() > MAX_AGE {
                    return Ok(());
                }
                output.as_mut().unwrap().push(&pcm, at)
            })();
            let mut s = self.state.lock();
            s.in_driver = None;
            if s.epoch == epoch {
                if let Err(error) = result {
                    tracing::warn!(%error, "iPad microphone output unavailable");
                    s.fail();
                } else if let Some(output) = &output {
                    s.meter = Some((Instant::now(), output.meter));
                    s.endpoint_muted = output.muted;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PCM: Message<'_> = Message::Samples(0, &[0; 882]);

    fn ready(session: u32, now: Instant) -> State {
        let mut s = State::default();
        s.found(Ok(Found::Ready), now);
        assert_eq!(s.follow(Some(session), now), Some(true));
        s
    }

    /// Session 7 with audio that the output plays.
    fn sharing(now: Instant) -> Receiver {
        let rx = Receiver::default();
        let mut s = rx.state.lock();
        *s = ready(7, now);
        assert!(s.accept(7, 1, PCM, now));
        s.live = true;
        drop(s);
        rx
    }

    const LATER: Duration = Duration::from_millis(250);

    #[test]
    fn stop_here_lets_the_device_start_again_by_hand_in_the_same_session() {
        let now = Instant::now();
        let rx = sharing(now);
        let gate = rx.state.lock().playback.as_ref().unwrap().0.clone();
        rx.stop_sharing();
        assert!(gate.is_stopped(), "silent at once");
        assert!(!rx.view().on_home);
        let mut s = rx.state.lock();
        assert!(s.frames.is_empty() && s.meter.is_none());
        assert_eq!(s.follow(Some(7), now), Some(false));
        // What was on its way, then its answer, then what that overtook.
        assert!(!s.accept(7, 2, PCM, now));
        assert!(!s.accept(7, 5, Message::Stop, now));
        assert!(!s.accept(7, 4, PCM, now));
        assert!(!s.accept(7, 5, Message::Stop, now), "its repeat");
        assert_eq!(s.follow(Some(7), now), Some(true), "offered at once");
        assert!(s.last_audio.is_none() && s.frames.is_empty());
        assert!(s.accept(7, 6, PCM, now), "shared again");
    }

    #[test]
    fn a_lost_answer_to_stop_needs_a_whole_quiet_lease() {
        let now = Instant::now();
        let rx = sharing(now);
        rx.stop_sharing();
        let mut s = rx.state.lock();
        assert_eq!(s.follow(Some(7), now), Some(false));
        let heard = now + Duration::from_secs(2);
        assert!(!s.accept(8, 90, Message::Stop, heard), "another session");
        assert!(!s.accept(7, 2, PCM, heard), "it didn't hear of it yet");
        assert_eq!(s.follow(Some(7), heard + LEASE / 2), Some(false));
        assert_eq!(s.follow(Some(7), heard + LEASE), Some(true));
    }

    /// A short hold can end before the device has heard of the Stop.
    #[test]
    fn a_hold_does_not_undo_a_stop() {
        let now = Instant::now();
        let rx = sharing(now);
        rx.stop_sharing();
        let mut s = rx.state.lock();
        s.follow(None, now);
        assert_eq!(s.follow(Some(7), now + LATER), Some(false));
        assert!(!s.accept(7, 2, PCM, now + LATER));
        // Its answer comes during the next hold.
        s.follow(None, now + LATER);
        assert!(!s.accept(7, 3, Message::Stop, now + LATER));
        assert_eq!(s.follow(Some(7), now + LATER), Some(true));
        // A cable takeover overtakes the next Stop. It is available for
        // manual use, but the new offer still reports the missed Stop.
        assert_eq!(s.pc_stops, 1);
        assert!(s.accept(7, 4, PCM, now + LATER));
        s.stop_sharing(now + LATER);
        assert_eq!(s.follow(Some(8), now + LATER), Some(true));
        assert_eq!(s.pc_stops, 2);
    }

    #[test]
    fn a_pause_ends_sharing_and_lasts_until_continue() {
        let now = Instant::now();
        for muted in [false, true] {
            let rx = sharing(now);
            if muted {
                rx.toggle_mute();
            }
            rx.set_paused(true);
            assert_eq!(rx.status(), Some(Status::Paused));
            assert!(!rx.view().on_home);
            rx.toggle_mute();
            assert_eq!(rx.state.lock().muted, muted, "nothing to mute");
            {
                let mut s = rx.state.lock();
                assert_eq!(s.follow(Some(7), now), Some(false));
                assert!(!s.accept(7, 2, PCM, now));
            }
            // Continue at once: what the device sends still ends first.
            rx.set_paused(false);
            let mut s = rx.state.lock();
            assert_eq!(s.pc_stops, 1, "Continue is not a second Stop");
            assert_eq!(s.follow(Some(7), now), Some(false));
            assert!(!s.accept(7, 3, PCM, now));
            assert!(!s.accept(7, 4, Message::Stop, now));
            assert_eq!(s.follow(Some(7), now), Some(true));
            let status = if muted { Status::Muted } else { Status::Ready };
            assert_eq!(s.status(), Some(status));
            // A pause without sharing has nothing to wait for.
            s.stop_sharing(now);
            assert!(s.stopping.is_none());
        }
    }

    #[test]
    fn muting_here_keeps_nothing_and_leaves_the_device_alone() {
        let now = Instant::now();
        let rx = sharing(now);
        let (gate, epoch) = {
            let s = rx.state.lock();
            (s.playback.as_ref().unwrap().0.clone(), s.epoch)
        };
        rx.toggle_mute();
        assert!(gate.is_stopped());
        assert_eq!(rx.status(), Some(Status::Muted));
        assert!(rx.view().on_home, "still shared");
        {
            let mut s = rx.state.lock();
            assert_ne!(s.epoch, epoch);
            assert!(!s.accept(7, 3, PCM, now));
            assert!(s.frames.is_empty() && s.playback.is_none());
            let next = now + Duration::from_millis(900);
            assert_eq!(s.follow(Some(7), next), Some(true));
        }
        rx.toggle_mute();
        {
            let mut s = rx.state.lock();
            assert_eq!(s.status(), Some(Status::Starting));
            assert!(s.view(now).on_home);
            assert!(!s.accept(7, 2, PCM, now), "from before");
            assert!(s.accept(7, 4, PCM, now));
        }
        // It outlasts the session, and alone it is no sharing.
        rx.toggle_mute();
        let mut s = rx.state.lock();
        assert_eq!(s.follow(Some(8), now), Some(true));
        assert_eq!(s.status(), Some(Status::Muted));
        assert!(!s.view(now).on_home);
        assert!(!s.accept(8, 1, PCM, now));
        assert!(s.view(now).on_home);
        // Silence from the device ends it, muted or not.
        s.follow(Some(8), now + Duration::from_secs(2));
        assert!(!s.view(now).on_home);
        s.toggle_mute();
        assert_eq!(s.status(), Some(Status::Ready));
        s.toggle_mute();
        assert_eq!(s.status(), Some(Status::Ready), "nothing to mute");
    }

    #[test]
    fn home_shows_sharing_and_what_cut_it_off() {
        let now = Instant::now();
        let rx = Receiver::default();
        *rx.state.lock() = ready(7, now);
        assert!(!rx.view().on_home, "only paired");
        for reason in ["stop", "stop here", "pause", "disconnect", "timeout"] {
            let rx = sharing(now);
            assert!(rx.view().on_home);
            match reason {
                "stop here" => rx.stop_sharing(),
                "pause" => rx.set_paused(true),
                _ => {
                    let mut s = rx.state.lock();
                    match reason {
                        "stop" => drop(s.accept(7, 2, Message::Stop, now)),
                        "disconnect" => drop(s.follow(None, now)),
                        _ => drop(s.follow(Some(7), now + Duration::from_secs(2))),
                    }
                }
            }
            assert!(!rx.view().on_home, "{reason}");
        }
        // Nobody ended this, so the reason stays until it works again.
        let rx = sharing(now);
        rx.state.lock().fail();
        assert!(rx.view().on_home);
        rx.try_again();
        let mut s = rx.state.lock();
        assert_eq!(s.status(), Some(Status::Failed(Problem::Driver)));
        assert!(s.view(now).on_home);
        assert!(s.starts_check(now));
        s.found(Ok(Found::Ready), now);
        assert!(!s.view(now).on_home);
        // A problem found while nothing is shared is for Performance alone.
        s.found(Err((Problem::Playback, "disabled".into())), now);
        assert_eq!(s.status(), Some(Status::Failed(Problem::Playback)));
        assert!(!s.view(now).on_home);
    }

    #[test]
    fn driver_timeouts_end_the_spinner_without_allowing_a_second_worker() {
        let now = Instant::now();
        let mut s = ready(7, now);
        assert!(s.starts_check_now(now));
        let late = now + CHECK_LIMIT + LATER;
        assert!(!s.starts_check(late));
        let view = s.view(late);
        assert!(view.stalled && !view.checking && !view.can_check);
        assert_eq!(view.status, Some(Status::Failed(Problem::Driver)));
        s.found(Ok(Found::Ready), late);
        assert!(!s.view(late).stalled);
        assert!(s.view(late).can_check);

        s.in_driver = Some(late);
        s.worker = true;
        let later = late + OUTPUT_LIMIT + LATER;
        s.watch_output(later);
        let view = s.view(later);
        assert!(view.stalled && !view.can_check);
        assert_eq!(view.status, Some(Status::Failed(Problem::Driver)));
        assert!(!s.starts_check_now(later));
    }

    #[test]
    fn asking_for_a_check_needs_no_device_and_keeps_a_pause() {
        let now = Instant::now();
        let mut s = State::default();
        assert_eq!(s.view(now).device, None);
        assert!(s.view(now).can_check && s.starts_check_now(now));
        assert!(s.view(now).checking && !s.view(now).can_check);
        assert!(!s.starts_check_now(now));
        for (found, device) in [
            (Ok(Found::Nothing), Device::NotInstalled),
            (Ok(Found::Muted), Device::Muted),
            (Ok(Found::Ready), Device::Ready),
        ] {
            s.found(found, now);
            assert_eq!(s.view(now).device, Some(device));
            assert_eq!(s.view(now).status, None, "no device to share");
        }
        s.worker = true;
        assert!(!s.view(now).can_check && !s.starts_check_now(now));

        let rx = Receiver::default();
        *rx.state.lock() = ready(7, now);
        rx.set_paused(true);
        let missing = Err((Problem::Recording, "disabled".into()));
        rx.state.lock().found(missing, now);
        rx.try_again();
        let mut s = rx.state.lock();
        assert!(s.starts_check(now));
        s.found(Ok(Found::Ready), now);
        assert_eq!(s.status(), Some(Status::Paused));
        assert_eq!(s.follow(Some(7), now), Some(false));
    }

    #[test]
    fn levels_go_with_the_output() {
        let now = Instant::now();
        let rx = sharing(now);
        let meter = Meter {
            peak: 0.5,
            ..Meter::default()
        };
        let measured = Some((now, meter));
        rx.state.lock().meter = measured;
        let s = rx.state.lock();
        assert_eq!(s.view(now).meter, Some(meter));
        assert_eq!(s.view(now + METER_LASTS).meter, None);
        drop(s);
        rx.toggle_mute();
        assert_eq!(rx.state.lock().meter, None);
    }

    #[test]
    fn microphone_session_switch_and_mute() {
        let rx = Receiver::default();
        let now = Instant::now();
        assert!(!rx.state.lock().accept(7, 1, PCM, now));
        {
            let mut s = rx.state.lock();
            s.found(Ok(Found::Ready), now);
            assert_eq!(s.follow(Some(7), now), Some(true));
            assert_eq!(s.follow(Some(7), now), None);
            for n in 10..35 {
                assert!(s.accept(7, n, PCM, now));
            }
            assert_eq!(s.frames.len(), 16);
            assert!(!s.accept(7, 13, PCM, now));
            assert!(!s.accept(8, 90, Message::Stop, now));
            assert_eq!(s.frames.len(), 16);
            assert_eq!(s.follow(Some(8), now), Some(true));
            assert!(s.frames.is_empty());
            assert!(!s.accept(7, 35, PCM, now));
            // Each session counts its records from the start.
            assert!(s.accept(8, 0, PCM, now));
        }
        rx.set_paused(true);
        let mut s = rx.state.lock();
        assert!(s.frames.is_empty());
        assert_eq!(s.follow(Some(8), now), Some(false));
        assert!(!s.accept(8, 1, PCM, now));
        assert_eq!(s.follow(None, now), None);
    }

    #[test]
    fn microphone_expires_and_stops() {
        let now = Instant::now();
        let mut s = ready(1, now);
        assert!(s.accept(1, 5, PCM, now));
        s.follow(Some(1), now + Duration::from_secs(2));
        assert!(s.frames.is_empty() && s.last_audio.is_none());
        assert!(s.accept(1, 6, PCM, now));
        s.accept(1, 7, Message::Stop, now);
        assert!(s.frames.is_empty() && s.last_audio.is_none());
    }

    #[test]
    fn reordered_samples_do_not_start_a_stopped_microphone() {
        let now = Instant::now();
        let mut s = ready(1, now);
        assert!(s.accept(1, 10, PCM, now));
        assert!(!s.accept(1, 13, Message::Stop, now));
        for late in [11, 12] {
            assert!(!s.accept(1, late, PCM, now));
        }
        assert!(s.frames.is_empty() && s.last_audio.is_none());
        assert!(s.accept(1, 14, PCM, now), "shared again");
    }

    #[test]
    fn a_late_stop_does_not_end_what_is_shared_since() {
        let now = Instant::now();
        let mut s = ready(1, now);
        assert!(s.accept(1, 10, PCM, now));
        assert!(s.accept(1, 12, PCM, now), "shared again");
        let epoch = s.epoch;
        assert!(!s.accept(1, 11, Message::Stop, now));
        assert_eq!((s.epoch, s.frames.len()), (epoch, 2));
    }

    /// The same session goes on after a hold, and so does its order.
    #[test]
    fn a_hold_ends_the_audio_and_keeps_the_order() {
        let now = Instant::now();
        let mut s = ready(1, now);
        assert!(s.accept(1, 10, PCM, now));
        s.follow(None, now);
        assert!(s.frames.is_empty());
        // Sent and heard while on hold.
        assert!(!s.accept(1, 12, PCM, now));
        assert!(!s.accept(1, 14, Message::Stop, now));
        assert_eq!(s.follow(Some(1), now), Some(true), "offered at once");
        for late in [9, 11, 13] {
            assert!(!s.accept(1, late, PCM, now));
        }
        assert!(s.accept(1, 15, PCM, now));
        // A new session of the same iPad begins afresh.
        s.failed = true;
        s.follow(None, now);
        assert_eq!(s.follow(Some(1), now), Some(false), "still failed");
        assert_eq!(s.follow(Some(2), now), Some(true));
        assert!(s.accept(2, 0, PCM, now));
    }

    #[test]
    fn nothing_is_offered_or_taken_before_the_device_is_found() {
        let rx = Receiver::default();
        let t = Instant::now();
        let mut s = rx.state.lock();
        assert!(!s.starts_check(t), "no session");
        assert_eq!(s.follow(Some(1), t), None);
        assert!(!s.accept(1, 1, PCM, t));
        assert!(s.starts_check(t) && !s.starts_check(t));
        s.found(Ok(Found::Nothing), t);
        assert_eq!(s.follow(Some(1), t), None);
        assert!(!s.starts_check(t + CHECK_AGAIN / 2));
        assert!(s.starts_check(t + CHECK_AGAIN), "installed meanwhile?");
        drop(s);
        assert!(rx.status().is_none());

        // The wrong DLL, or no such device.
        let mut s = rx.state.lock();
        s.found(Err((Problem::Driver, "missing".into())), t);
        assert_eq!(s.follow(Some(1), t), Some(false));
        assert!(!s.accept(1, 2, PCM, t));
        assert!(!s.starts_check(t));
        drop(s);
        assert!(matches!(rx.status(), Some(Status::Failed(Problem::Driver))));
        rx.set_paused(false);
        assert!(matches!(rx.status(), Some(Status::Failed(Problem::Driver))));
        let mut s = rx.state.lock();
        assert!(s.starts_check(t), "asked to try again");
        s.found(Ok(Found::Ready), t);
        assert_eq!(s.follow(Some(1), t), Some(true), "offered at once");
        assert!(!s.starts_check(t + CHECK_AGAIN));
        // A later session looks again, and one right after doesn't.
        assert_eq!(s.follow(Some(2), t + CHECK_LASTS / 2), Some(true));
        assert_eq!(s.follow(Some(3), t + CHECK_LASTS), None);
        assert!(s.starts_check(t + CHECK_LASTS));
    }

    #[test]
    fn sharing_during_a_device_check_waits_for_fresh_audio_without_an_output_timeout() {
        for manual in [false, true] {
            let now = Instant::now();
            let mut s = ready(7, now);
            let start = now + CHECK_LASTS;
            assert!(if manual {
                s.starts_check_now(start)
            } else {
                s.starts_check(start)
            });
            assert!(!s.accept(7, 1, PCM, start));
            assert_eq!(s.status(), Some(Status::Starting));
            let later = start + OUTPUT_LIMIT + Duration::from_millis(50);
            assert!(!s.accept(7, 2, PCM, later));
            assert_eq!(s.follow(Some(7), later), Some(true));
            assert!(s.playback.is_none() && s.frames.is_empty());
            s.found(Ok(Found::Ready), later);
            assert!(!s.accept(7, 2, PCM, later), "already seen during the check");
            assert!(s.accept(7, 3, PCM, later));
            assert_eq!(s.frames.len(), 1);
        }
    }

    #[test]
    fn stop_during_a_device_check_discards_audio_until_a_new_share() {
        let now = Instant::now();
        let mut s = ready(7, now);
        assert!(s.starts_check_now(now));
        assert!(!s.accept(7, 1, PCM, now));
        s.stop_sharing(now);
        s.found(Ok(Found::Ready), now);
        assert!(!s.accept(7, 2, PCM, now));
        assert_eq!(s.follow(Some(7), now), Some(false));
        assert!(!s.accept(7, 4, Message::Stop, now));
        assert!(!s.accept(7, 3, PCM, now));
        assert!(s.playback.is_none() && s.frames.is_empty());
        assert!(s.accept(7, 5, PCM, now));
    }

    #[test]
    fn a_disabled_endpoint_is_named_and_an_idle_offer_is_checked_again() {
        for problem in [Problem::Recording, Problem::Playback] {
            let t = Instant::now();
            let rx = Receiver::default();
            let mut s = rx.state.lock();
            *s = ready(7, t);
            let later = t + CHECK_LASTS;
            assert!(s.starts_check(later));
            s.found(Err((problem, "disabled".into())), later);
            assert_eq!(s.follow(Some(7), later), Some(false));
            assert!(!s.accept(7, 12, PCM, later));
            drop(s);
            assert!(matches!(rx.status(), Some(Status::Failed(which)) if which == problem));
            rx.set_paused(false);
            assert!(matches!(rx.status(), Some(Status::Failed(which)) if which == problem));
            let mut s = rx.state.lock();
            assert!(s.starts_check(later));
            s.found(Ok(Found::Ready), later);
            assert_eq!(s.follow(Some(7), later), Some(true));
        }
    }

    #[test]
    fn a_driver_that_does_not_pull_audio_never_reports_live() {
        let now = Instant::now();
        let mut s = ready(1, now);
        assert!(s.accept(1, 1, PCM, now));
        let later = now + OUTPUT_LIMIT + Duration::from_millis(10);
        assert!(s.accept(1, 2, PCM, later));
        assert_eq!(s.follow(Some(1), later), Some(false));
        assert!(s.failed && !s.live && s.playback.is_none());
        assert!(s.frames.is_empty());
    }

    #[test]
    fn a_worker_stuck_in_the_driver_blocks_reuse_even_across_sessions() {
        let now = Instant::now();
        let mut s = ready(1, now);
        assert!(s.accept(1, 1, PCM, now));
        s.worker = true;
        s.in_driver = Some(now);
        let later = now + OUTPUT_LIMIT + Duration::from_millis(10);
        assert_eq!(s.follow(Some(1), later), Some(false));
        assert_eq!(s.follow(Some(2), later), Some(false));
        assert!(!s.accept(2, 1, PCM, later));
        assert!(!s.starts_check(later + CHECK_AGAIN));
        assert!(s.failed && !s.live);
        s.in_driver = None;
        s.worker = false;
        assert_eq!(s.follow(Some(3), later), Some(true));
    }

    #[test]
    fn a_driver_that_hangs_is_unavailable_and_asked_once() {
        let t = Instant::now();
        let mut s = State::default();
        s.follow(Some(1), t);
        assert!(s.starts_check(t));
        let later = t + CHECK_LIMIT + Duration::from_secs(1);
        assert!(!s.starts_check(later));
        assert_eq!(s.follow(Some(1), later), Some(false));
        assert!(!s.starts_check(later + CHECK_AGAIN));
        s.found(Ok(Found::Ready), later);
        assert_eq!(s.follow(Some(1), later), Some(true));
    }
}
