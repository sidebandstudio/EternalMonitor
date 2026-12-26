//! One browser, from its answered offer to its goodbye. It logs in, and from
//! then on this passes it the session's pictures and audio, and passes the
//! session its input, its reports and its signs of life.

use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

use eternal_wire::v2::control::{
    encode_control, parse_control, ByeReason, ControlMessage, DeviceState, HelloAck, HelloStatus,
    Ping, ScreenAsk, ScreenState, Wish, DEVICE_SENDS_INPUT, DEVICE_SETTINGS_VERSION,
    FEATURE_DEVICE_SETTINGS, FEATURE_LIVE_HOST_CAPS, FEATURE_SCREEN_CONTROLS, FEATURE_TABLET,
    HOSTCAP_DEVICE_SETTINGS, HOSTCAP_SCREEN_CONTROLS, HOSTCAP_TABLET, MODE_SECOND_SCREEN,
    MODE_TABLET, MORE_TOUCH, SCREEN_MODE, SCREEN_TURN, TURN_SIDEWAYS, TURN_UPRIGHT,
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{mpsc, watch};
use tokio::time::{interval, sleep_until, timeout};
use tracing::{debug, info, warn};

use super::audio::{self, AudioClock};
use super::input;
use super::limits::Place;
use super::login::{Attempt, Login, Refusal};
use super::peer::{now, Peer, PeerEvent};
use super::report::{Counts, Reports};
use super::video::VideoFeed;
use crate::control::SharedControl;
use crate::transport::browser::{AccessUnit, BrowserLink, Media};
use crate::transport::pacer::PacingClock;
use crate::transport::session::EndReason;

/// From the answered offer to the login. The page sends it as soon as it is
/// connected.
const LOGIN_LIMIT: Duration = Duration::from_secs(10);
/// How often the login is repeated until the session answers, and for how
/// long: past the moment nobody listens between two pipelines.
const HELLO_RESEND: Duration = Duration::from_millis(250);
const HELLO_LIMIT: Duration = Duration::from_secs(5);
/// How often a view checks that the session still has it.
const CHECK: Duration = Duration::from_millis(500);
/// Without a word from the session for this long, it is gone: as long as an
/// iPad waits. It sends a heartbeat every second, through restarts too.
const HOST_SILENT: Duration = Duration::from_secs(8);

/// Where the page is served: an address, or unspecified for every one. None
/// once the viewer stops.
pub(super) type Serving = Option<Ipv4Addr>;

/// What every browser's task needs of the app.
#[derive(Clone)]
pub(super) struct Context {
    pub shared: SharedControl,
    pub serving: watch::Receiver<Serving>,
    /// The threads views run on.
    pub views: tokio::runtime::Handle,
    /// Held by every task; the viewer has stopped once all are dropped.
    pub _running: mpsc::Sender<()>,
}

impl Context {
    /// Returns once the page is no longer served on `local`, with the reason
    /// the page has words for.
    async fn withdrawn(&mut self, local: IpAddr) -> &'static str {
        loop {
            match *self.serving.borrow_and_update() {
                Some(ip) if ip.is_unspecified() || ip == local => {}
                Some(_) => return "network_changed",
                None => return "stopped",
            }
            if self.serving.changed().await.is_err() {
                return "stopped";
            }
        }
    }
}

/// What the page says every half second while it shows the picture.
#[derive(Deserialize)]
struct Word {
    /// Milliseconds on the page's clock, as in its input.
    time: u64,
    /// Not every browser has them, and none at first.
    video: Option<Counts>,
    /// It has played the sound in this view. One muted later still counts:
    /// that is meant to silence it, not to have the PC start.
    #[serde(default)]
    sound: bool,
    screen: Option<Change>,
    #[serde(default)]
    refresh: bool,
    #[serde(default, rename = "reduceRate")]
    reduce_rate: bool,
    #[serde(default, rename = "restoreRate")]
    restore_rate: bool,
}

/// The page repeats one wish until the window has read it.
#[derive(Deserialize)]
struct Change {
    number: u32,
    mode: Option<u8>,
    turn: Option<u8>,
}

impl Change {
    fn wish(&self, state: ScreenState) -> Option<Wish> {
        let (kind, value) = match (self.mode, self.turn) {
            (Some(mode @ MODE_SECOND_SCREEN..=MODE_TABLET), None)
                if state.modes & (1 << mode) != 0 =>
            {
                (SCREEN_MODE, mode)
            }
            (None, Some(turn @ (TURN_SIDEWAYS | TURN_UPRIGHT)))
                if state.mode == MODE_SECOND_SCREEN =>
            {
                (SCREEN_TURN, turn)
            }
            _ => return None,
        };
        (state.can & (1 << kind) != 0).then_some(Wish {
            number: self.number,
            kind,
            value,
        })
    }
}

#[derive(Deserialize)]
struct Greeting {
    #[serde(default)]
    named: bool,
    #[serde(default)]
    controls: bool,
    #[serde(default)]
    recovery: bool,
    #[serde(default, rename = "restoreRate")]
    restore_rate: bool,
    #[serde(default)]
    light: bool,
    #[serde(flatten)]
    login: Login,
}

/// How a view ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// The browser left.
    Left,
    /// The PC ended it, for the reason the page has words for.
    Told(&'static str),
}

/// Runs a browser's connection until it is paired, turned away or gone. A
/// paired one goes on with [`view`], on the threads for that.
pub(super) async fn run(mut peer: Peer, mut place: Place, mut context: Context) {
    let local = peer.local_ip();
    let login = tokio::select! {
        biased;
        _ = context.withdrawn(local) => None,
        _ = place.wanted() => None,
        login = timeout(LOGIN_LIMIT, hear_login(&mut peer)) => login.ok().flatten(),
    };
    // From here the place is this browser's until it has its answer.
    let entered = match login.filter(|_| place.hold(true)) {
        None => Ok(None),
        Some(login) => {
            let shared = context.shared.clone();
            tokio::select! {
                biased;
                _ = context.withdrawn(local) => Ok(None),
                entered = enter(&mut peer, &shared, &login) => entered,
            }
        }
    };
    match entered {
        Ok(Some(viewer)) => {
            let views = context.views.clone();
            views.spawn(view(peer, viewer, context));
        }
        Ok(None) => peer.close(None).await,
        Err(refusal) => {
            debug!(reason = refusal.code(), "A browser was turned away");
            place.hold(false);
            let words = json!({ "error": refusal.code() });
            tokio::select! {
                biased;
                _ = place.wanted() => {}
                _ = peer.close(Some(words)) => {}
            }
        }
    }
}

/// The page's login. None if the browser left first.
async fn hear_login(peer: &mut Peer) -> Option<Vec<u8>> {
    loop {
        match peer.next().await {
            PeerEvent::Session(message) => return Some(message),
            PeerEvent::Closed => return None,
            _ => {}
        }
    }
}

/// Asks the session to let the browser in. None if the browser left.
async fn enter(
    peer: &mut Peer,
    shared: &SharedControl,
    login: &[u8],
) -> Result<Option<Viewer>, Refusal> {
    let Greeting {
        named,
        controls,
        recovery,
        restore_rate,
        light,
        mut login,
    } = serde_json::from_slice(login).map_err(|_| Refusal::BadRequest)?;
    if !peer.takes_video() {
        return Err(Refusal::Unsupported);
    }
    login.audio &= peer.takes_audio();
    // The PC decides on control. A page can only leave it out.
    login.input &= super::door::ACCESS
        .try_with(super::door::Access::control)
        .unwrap_or(cfg!(any(test, feature = "test-hooks")));
    let token = shared.pairing.lock().ack_token();
    let mut attempt = login.attempt(&token, shared.effective_fps())?;
    // A read-only browser watches at the host's size. Zero denotes no
    // requested panel size and leaves the driver's default modes in use.
    if !login.input {
        attempt.hello.screen_px_w = 0;
        attempt.hello.screen_px_h = 0;
        attempt.hello.screen_pt_w = 0;
        attempt.hello.screen_pt_h = 0;
    }
    if recovery {
        attempt.hello.feature_caps |= FEATURE_DEVICE_SETTINGS;
        if light {
            attempt.hello.preferred_fps = 30;
        }
    }
    if controls {
        attempt.hello.feature_caps |= FEATURE_SCREEN_CONTROLS;
        if login.input {
            attempt.hello.feature_caps |= FEATURE_DEVICE_SETTINGS | FEATURE_LIVE_HOST_CAPS;
            if shared.screen_controls.available() {
                attempt.hello.feature_caps |= FEATURE_TABLET;
            }
        }
    }
    let mut link = shared.browsers.open();
    let Some(ack) = timeout(HELLO_LIMIT, greet(peer, &mut link, &attempt))
        .await
        .map_err(|_| Refusal::NoAnswer)?
    else {
        return Ok(None);
    };
    if ack.status != HelloStatus::Ok {
        return Err(match Refusal::from_status(ack.status) {
            Refusal::WrongCode if !shared.pairing.lock().required => Refusal::PairingOff,
            Refusal::WrongCode if !login.saved.is_empty() => Refusal::SavedExpired,
            refusal => refusal,
        });
    }
    // The token the session let it in by: the one it was just given for a
    // code, or else the one its credential stood for.
    let granted = if login.saved.is_empty() {
        ack.auth_token
    } else {
        attempt.hello.auth_token
    };
    let saved = login.remember.then(|| attempt.keepsake(&granted));
    let mut ready = json!({ "ready": true, "saved": saved });
    if named {
        ready["computer"] = json!(shared.computer.shown());
    }
    let touch = controls && login.input && ack.more & MORE_TOUCH != 0;
    if controls {
        ready["input"] = json!(login.input);
        ready["touch"] = json!(touch);
        ready["tablet"] = json!(ack.host_caps & HOSTCAP_TABLET != 0);
        ready["width"] = json!(ack.stream_config.width);
        ready["height"] = json!(ack.stream_config.height);
    }
    if recovery {
        ready["recovery"] = json!(true);
    }
    let adjustable = recovery && ack.host_caps & HOSTCAP_DEVICE_SETTINGS != 0;
    if adjustable && restore_rate {
        ready["restoreRate"] = json!(true);
    }
    if super::door::ACCESS
        .try_with(|access| access.ready(&mut ready))
        .is_ok_and(|ok| !ok)
    {
        return Ok(None);
    }
    peer.tell(&ready);
    let mut viewer = Viewer::new(ack.session_id, link, shared.clone());
    viewer.recovery = recovery;
    viewer.restore_rate = adjustable && restore_rate;
    viewer.light = light;
    if adjustable {
        viewer.rate_flags = Some(if login.input { DEVICE_SENDS_INPUT } else { 0 });
    }
    viewer.touch = touch;
    viewer.controls = controls && ack.host_caps & HOSTCAP_SCREEN_CONTROLS != 0;
    viewer.input = login.input;
    viewer.change_display = viewer.controls && login.input && !cfg!(target_os = "macos");
    // The browser is there: it just logged in.
    viewer.send(ControlMessage::Ping(Ping { t1_us: 0 })).await;
    Ok(Some(viewer))
}

/// Sends the HELLO2 until the session answers it. None if the browser left.
async fn greet(peer: &mut Peer, link: &mut BrowserLink, attempt: &Attempt) -> Option<HelloAck> {
    let hello = encode_control(0, 1, &ControlMessage::Hello2(attempt.hello.clone()));
    let mut resend = interval(HELLO_RESEND);
    loop {
        tokio::select! {
            Some(datagram) = link.control.recv() => {
                if let Ok((_, ControlMessage::HelloAck(ack))) = parse_control(&datagram) {
                    if ack.client_nonce == attempt.hello.client_nonce {
                        return Some(ack);
                    }
                }
            }
            _ = resend.tick() => link.send(hello.clone()).await,
            event = peer.next() => if event == PeerEvent::Closed { return None },
        }
    }
}

/// Runs a paired browser's view to its end.
async fn view(peer: Peer, mut viewer: Viewer, mut context: Context) {
    let local = peer.local_ip();
    let mut peer = match peer.settle_here() {
        Ok(peer) => peer,
        Err(error) => return warn!(%error, "Could not start a browser's view"),
    };
    match PacingClock::new() {
        Ok(clock) => peer.pace_with(clock),
        Err(error) => warn!(%error, "Sending to a browser without pacing"),
    }
    let end = tokio::select! {
        biased;
        reason = context.withdrawn(local) => End::Told(reason),
        end = viewer.run(&mut peer) => end,
    };
    info!(peer = %viewer.link.peer(), ?end, "A browser's view ended");
    viewer
        .send(ControlMessage::Bye(ByeReason::UserDisconnect))
        .await;
    drop(viewer);
    let last_words = match end {
        End::Left => None,
        End::Told(reason) => Some(json!({ "ended": reason })),
    };
    peer.close(last_words).await;
}

/// A paired browser with a session. What it may do is the session's to say.
struct Viewer {
    session_id: u32,
    link: BrowserLink,
    shared: SharedControl,
    sequence: u32,
    feed: VideoFeed,
    audio: AudioClock,
    reports: Reports,
    host_heard: Instant,
    /// The session was over at the last check. Its goodbye says more than
    /// that, and has until the next one to arrive.
    seen_over: bool,
    controls: bool,
    change_display: bool,
    input: bool,
    touch: bool,
    recovery: bool,
    restore_rate: bool,
    light: bool,
    /// Keep the input choice on every change of rate.
    rate_flags: Option<u8>,
    screen: Option<ScreenState>,
}

enum Next {
    Peer(PeerEvent),
    Media(Media),
}

impl Viewer {
    fn new(session_id: u32, link: BrowserLink, shared: SharedControl) -> Self {
        Self {
            session_id,
            link,
            shared,
            sequence: 1,
            feed: VideoFeed::new(session_id, now()),
            audio: AudioClock::default(),
            reports: Reports::default(),
            host_heard: now(),
            seen_over: false,
            controls: false,
            change_display: false,
            input: false,
            touch: false,
            recovery: false,
            restore_rate: false,
            light: false,
            rate_flags: None,
            screen: None,
        }
    }

    async fn run(&mut self, peer: &mut Peer) -> End {
        let mut check = interval(CHECK);
        loop {
            let request_due = self.feed.request_due();
            // The browser and its media take turns, after everything that
            // must not wait for either.
            let next = async {
                tokio::select! {
                    event = peer.next() => Next::Peer(event),
                    media = self.link.media.next() => Next::Media(media),
                }
            };
            let next = tokio::select! {
                biased;
                Some(datagram) = self.link.control.recv() => {
                    if let Some(end) = self.hear_host(peer, &datagram) {
                        return end;
                    }
                    continue;
                }
                _ = check.tick() => {
                    if let Some(end) = self.over() {
                        return end;
                    }
                    continue;
                }
                _ = sleep_until(request_due.unwrap_or_else(now).into()), if request_due.is_some() => {
                    if let Some(request) = self.feed.request(now()) {
                        self.send(ControlMessage::KeyframeRequest(request)).await;
                    }
                    continue;
                }
                next = next => next,
            };
            match next {
                Next::Peer(PeerEvent::Session(message)) => self.hear_page(&message).await,
                Next::Peer(PeerEvent::Input(message)) => self.relay(&message).await,
                Next::Peer(PeerEvent::NeedsKeyframe) => self.feed.browser_needs_keyframe(now()),
                Next::Peer(PeerEvent::Closed) => return End::Left,
                Next::Media(Media::Picture(picture)) => self.show(peer, picture),
                Next::Media(Media::Audio(datagram)) => {
                    if let Some((header, opus)) = audio::packet(&datagram, self.session_id) {
                        peer.send_audio(self.audio.at(&header), opus);
                    }
                }
            }
        }
    }

    async fn send(&mut self, message: ControlMessage) {
        self.sequence = self.sequence.wrapping_add(1);
        self.link
            .send(encode_control(self.session_id, self.sequence, &message))
            .await;
    }

    fn show(&mut self, peer: &mut Peer, picture: AccessUnit) {
        let now = now();
        let Some(time) = self.feed.take(&picture, now) else {
            return;
        };
        self.reports
            .follow(picture.stream_epoch, peer.video_packets());
        if !peer.send_video(time, picture.captured, picture.data) {
            self.feed.lost(now);
        }
    }

    /// One control datagram from the session. Some once it is over.
    fn hear_host(&mut self, peer: &mut Peer, datagram: &[u8]) -> Option<End> {
        let (header, message) = parse_control(datagram).ok()?;
        if header.session_id != self.session_id {
            return None;
        }
        self.host_heard = now();
        let reason = match message {
            ControlMessage::Bye(reason) => reason,
            ControlMessage::ScreenState(state) if self.change_display => {
                self.screen = Some(state);
                peer.tell(&json!({"screen": {
                    "mode": state.mode, "modes": state.modes, "turn": state.turn,
                    "can": state.can, "busy": state.busy, "handled": state.handled
                }}));
                return None;
            }
            ControlMessage::Heartbeat(beat) if self.controls || self.touch => {
                if beat.host_caps.is_some() && beat.more & MORE_TOUCH == 0 {
                    self.touch = false;
                }
                peer.tell(
                    &json!({"notice": beat.notice, "touch": self.touch, "width": beat.stream_config.width,
                                  "height": beat.stream_config.height}),
                );
                return None;
            }
            _ => return None,
        };
        Some(End::Told(match reason {
            // As an iPad hears it: Stop on the PC, or the app quit.
            ByeReason::UserDisconnect | ByeReason::HostShuttingDown => "stopped",
            ByeReason::HostDisconnected => "disconnected",
            ByeReason::Superseded => "replaced",
            ByeReason::HostSleeping => "sleeping",
            ByeReason::HostPoweringOff => "powering_off",
            // It went silent, or a restart took too long: connecting again
            // may well work.
            _ => "reconnect",
        }))
    }

    /// The page still shows the picture. Only that and its input count as
    /// signs of life.
    async fn hear_page(&mut self, message: &[u8]) {
        let Ok(word) = serde_json::from_slice::<Word>(message) else {
            return;
        };
        if self.recovery && word.refresh {
            self.feed.browser_needs_keyframe(now());
        }
        if (word.reduce_rate && !self.light)
            || (self.restore_rate && word.restore_rate && self.light && !word.reduce_rate)
        {
            if let Some(flags) = self.rate_flags {
                self.light = word.reduce_rate;
                self.send(ControlMessage::DeviceState(DeviceState {
                    version: DEVICE_SETTINGS_VERSION,
                    flags,
                    preferred_fps: if self.light { 30 } else { 0 },
                    ..Default::default()
                }))
                .await;
            }
        }
        if let Some(wish) = word
            .screen
            .filter(|_| self.change_display)
            .and_then(|change| change.wish(self.screen?))
        {
            self.send(ControlMessage::ScreenAsk(ScreenAsk { wishes: vec![wish] }))
                .await;
        }
        if word.sound && self.input {
            *self.shared.device_plays.lock() = Some((self.session_id, true));
        }
        let t1_us = input::page_time_us(word.time);
        self.send(ControlMessage::Ping(Ping { t1_us })).await;
        let report = word
            .video
            .and_then(|counts| self.reports.receiver_report(counts));
        if let Some(report) = report {
            self.send(ControlMessage::ReceiverReport(report)).await;
        }
    }

    async fn relay(&mut self, message: &[u8]) {
        if !self.input {
            return;
        }
        // The number only has to differ from the last events'.
        let next = self.sequence.wrapping_add(1);
        if self.touch && message.starts_with(b"[[") {
            if let Some(frame) = input::fingers(message, next) {
                self.send(ControlMessage::Fingers(frame)).await;
            }
        } else if let Some(event) = input::parse(message, next) {
            self.send(ControlMessage::InputEvent(event)).await;
        }
    }

    /// Asks the session itself whether the view is over, so that it ends
    /// also when no goodbye came.
    fn over(&mut self) -> Option<End> {
        let session = self.shared.session.lock();
        if session.session_id() == Some(self.session_id) {
            let silent = now().saturating_duration_since(self.host_heard);
            return (silent >= HOST_SILENT).then_some(End::Told("no_answer"));
        }
        let reason = session
            .last_end()
            .filter(|(ended, _)| *ended == self.session_id)
            .map(|(_, reason)| reason);
        Some(End::Told(match reason {
            Some(EndReason::Revoked) => "pairing_changed",
            Some(EndReason::Superseded) | None => "replaced",
            _ if !std::mem::replace(&mut self.seen_over, true) => return None,
            Some(EndReason::Shutdown | EndReason::Stopped) => "stopped",
            Some(_) => "reconnect",
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::browser::BrowserLinks;
    use crate::transport::session::StreamStop;
    use std::sync::Arc;

    #[test]
    fn a_page_can_only_ask_for_modes_and_turns_the_window_offers() {
        let mut state = ScreenState {
            mode: MODE_SECOND_SCREEN,
            modes: 1 << MODE_SECOND_SCREEN,
            can: 1 << SCREEN_MODE,
            ..Default::default()
        };
        let ask = |change, state| {
            serde_json::from_value::<Change>(change)
                .unwrap()
                .wish(state)
        };
        assert_eq!(
            ask(json!({"number": 7, "mode": 1}), state),
            Some(Wish {
                number: 7,
                kind: SCREEN_MODE,
                value: MODE_SECOND_SCREEN
            })
        );
        assert_eq!(ask(json!({"number": 8, "mode": 3}), state), None);
        assert_eq!(ask(json!({"number": 8, "turn": 2}), state), None);
        state.can |= 1 << SCREEN_TURN;
        assert_eq!(
            ask(json!({"number": 8, "turn": 2}), state),
            Some(Wish {
                number: 8,
                kind: SCREEN_TURN,
                value: TURN_UPRIGHT
            })
        );
        state.mode = eternal_wire::v2::control::MODE_MIRROR;
        assert_eq!(ask(json!({"number": 8, "turn": 2}), state), None);
    }

    #[tokio::test]
    async fn a_view_only_browser_sends_only_its_heartbeat() {
        use crate::transport::usb::LinkEvent;
        let (shared, session_id) = crate::transport::test_session(0);
        let links = Arc::new(BrowserLinks::default());
        let mut port = links.serve();
        let mut viewer = Viewer::new(session_id, links.open(), shared);
        viewer.controls = true;
        viewer.screen = Some(ScreenState {
            mode: MODE_SECOND_SCREEN,
            can: 1 << SCREEN_TURN,
            ..Default::default()
        });
        viewer
            .relay(b"[1,0,1,32768,65535,725,0,0,0,-12,30,1500]")
            .await;
        viewer
            .hear_page(br#"{"time":111,"sound":true,"screen":{"number":6,"turn":2}}"#)
            .await;
        let LinkEvent::Datagram(_, bytes) = timeout(Duration::from_secs(1), port.receive())
            .await
            .unwrap()
        else {
            panic!("expected a heartbeat")
        };
        assert!(matches!(
            parse_control(&bytes).unwrap().1,
            ControlMessage::Ping(_)
        ));
        assert!(viewer.shared.device_plays.lock().is_none());
    }

    #[tokio::test]
    async fn a_view_relays_a_turn_and_only_negotiated_touch_contacts() {
        use crate::transport::usb::LinkEvent;
        let (shared, session_id) = crate::transport::test_session(0);
        let links = Arc::new(BrowserLinks::default());
        let mut port = links.serve();
        let mut viewer = Viewer::new(session_id, links.open(), shared);
        viewer.input = true;
        viewer.change_display = true;
        viewer.screen = Some(ScreenState {
            mode: MODE_SECOND_SCREEN,
            can: 1 << SCREEN_TURN,
            ..Default::default()
        });
        let contact = b"[[[7,0,32768,32768,700]],125]";
        viewer.relay(contact).await;
        viewer
            .hear_page(br#"{"time":111,"screen":{"number":6,"turn":2}}"#)
            .await;
        viewer.touch = true;
        viewer.relay(contact).await;
        let mut messages = vec![];
        for _ in 0..3 {
            let LinkEvent::Datagram(_, bytes) = timeout(Duration::from_secs(1), port.receive())
                .await
                .unwrap()
            else {
                panic!("expected a control message");
            };
            let (header, message) = parse_control(&bytes).unwrap();
            assert_eq!(header.session_id, session_id);
            messages.push(message);
        }
        let ControlMessage::ScreenAsk(ask) = &messages[0] else {
            panic!("expected a turn");
        };
        assert_eq!(
            ask.wishes,
            [Wish {
                number: 6,
                kind: SCREEN_TURN,
                value: TURN_UPRIGHT
            }]
        );
        assert!(matches!(messages[1], ControlMessage::Ping(_)));
        let ControlMessage::Fingers(frame) = &messages[2] else {
            panic!("expected touch");
        };
        assert_eq!(frame.fingers[0].contact, 7);
        assert_eq!(frame.fingers[0].x_norm, 32768);
    }

    #[tokio::test]
    async fn a_lighter_stream_keeps_the_original_input_choice() {
        use crate::transport::usb::LinkEvent;
        use eternal_wire::v2::control::DEVICE_SENDS_INPUT;
        for flags in [0, DEVICE_SENDS_INPUT] {
            let (shared, session_id) = crate::transport::test_session(0);
            let links = Arc::new(BrowserLinks::default());
            let mut port = links.serve();
            let mut viewer = Viewer::new(session_id, links.open(), shared);
            viewer.recovery = true;
            viewer.restore_rate = true;
            viewer.rate_flags = Some(flags);
            for _ in 0..2 {
                viewer
                    .hear_page(br#"{"time":1,"refresh":true,"reduceRate":true}"#)
                    .await;
            }
            for _ in 0..2 {
                viewer.hear_page(br#"{"time":2,"restoreRate":true}"#).await;
            }
            for i in 0..6 {
                let LinkEvent::Datagram(_, bytes) = timeout(Duration::from_secs(1), port.receive())
                    .await
                    .unwrap()
                else {
                    panic!("expected a control message");
                };
                let (_, message) = parse_control(&bytes).unwrap();
                if i == 0 || i == 3 {
                    let ControlMessage::DeviceState(state) = message else {
                        panic!("expected a rate change")
                    };
                    assert_eq!(state.preferred_fps, if i == 0 { 30 } else { 0 });
                    assert_eq!(state.flags, flags);
                } else {
                    assert!(matches!(message, ControlMessage::Ping(_)));
                }
            }
        }
    }

    /// A view of a session that is on, whose browser gets more pictures and
    /// audio than it can take, from a thread that never pauses.
    async fn flooded(
        act: impl FnOnce(&SharedControl, &crate::transport::browser::BrowserPort, u32),
    ) -> (End, Duration) {
        let (shared, session_id) = crate::transport::test_session(0);
        let links = Arc::new(BrowserLinks::default());
        let port = Arc::new(links.serve());
        let link = links.open();
        let id = 1;
        let mut viewer = Viewer::new(session_id, link, shared.clone());
        let mut rtc = str0m::Rtc::builder().build(now());
        let mut change = rtc.sdp_api();
        change.add_channel("session".into());
        let offer = change.apply().unwrap().0.to_sdp_string();
        let Ok((mut peer, _)) = Peer::answer(&offer, Ipv4Addr::LOCALHOST) else {
            panic!("no answer");
        };
        let flooding = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let flood = std::thread::spawn({
            let (port, flooding) = (Arc::clone(&port), Arc::clone(&flooding));
            move || {
                let audio = eternal_wire::v2::audio::AudioHeader {
                    session_id,
                    stream_epoch: 1,
                    audio_seq: 1,
                    capture_ts_us: 0,
                    discontinuity: false,
                }
                .encode(&[0xf8; 100])
                .unwrap();
                let mut frame_seq = 0;
                while flooding.load(std::sync::atomic::Ordering::Relaxed) {
                    frame_seq += 1;
                    let _ = port.send(id, &audio);
                    let _ = port.send_picture(
                        id,
                        AccessUnit {
                            session_id,
                            stream_epoch: 1,
                            frame_seq,
                            is_keyframe: true,
                            captured: now(),
                            data: vec![0x65; 10_000],
                        },
                    );
                }
            }
        });
        let run = async {
            let end = viewer.run(&mut peer).await;
            (end, now())
        };
        let acted = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            act(&shared, &port, session_id);
            now()
        };
        let ended = async { tokio::join!(run, acted) };
        let ((end, at), acted) = timeout(Duration::from_secs(10), ended)
            .await
            .expect("the view ends");
        flooding.store(false, std::sync::atomic::Ordering::Relaxed);
        flood.join().unwrap();
        (end, at.saturating_duration_since(acted))
    }

    #[tokio::test]
    async fn a_goodbye_reaches_a_browser_however_busy_its_media_is() {
        let (end, took) = flooded(|_, port, session_id| {
            let bye = ControlMessage::Bye(ByeReason::HostSleeping);
            port.send(1, &encode_control(session_id, 1, &bye)).unwrap();
        })
        .await;
        assert_eq!(end, End::Told("sleeping"));
        assert!(took < Duration::from_millis(250), "{took:?}");
    }

    /// And without one, the session itself is asked.
    #[tokio::test]
    async fn a_view_ends_with_its_session_when_no_goodbye_comes() {
        let (end, took) = flooded(|shared, _, _| {
            let stopped = shared.session.lock().shut_down(now(), StreamStop::User);
            assert!(stopped.is_some());
        })
        .await;
        assert_eq!(end, End::Told("stopped"));
        assert!(took < CHECK * 3, "{took:?}");
    }
}
