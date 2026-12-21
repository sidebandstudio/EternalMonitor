//! One browser, from its answered offer to its goodbye. It logs in, and from
//! then on this passes it the session's pictures and audio, and passes the
//! session its input, its reports and its signs of life.

use std::time::{Duration, Instant};

use eternal_wire::v2::control::{
    encode_control, parse_control, ByeReason, ControlMessage, HelloAck, HelloStatus, Ping,
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::watch;
use tokio::time::{interval, sleep_until, timeout};
use tracing::{debug, info, warn};

use super::audio::{self, AudioClock};
use super::input;
use super::limits::Ticket;
use super::login::{Attempt, Login, Refusal};
use super::peer::{now, Peer, PeerEvent};
use super::report::Reports;
use super::video::VideoFeed;
use crate::control::SharedControl;
use crate::transport::browser::{AccessUnit, BrowserLink, Outgoing};
use crate::transport::pacer::PacingClock;

/// From the answered offer to the login. The page sends it as soon as it is
/// connected.
const LOGIN_LIMIT: Duration = Duration::from_secs(10);
/// How often the login is repeated until the session answers, and for how
/// long: past the moment nobody listens between two pipelines.
const HELLO_RESEND: Duration = Duration::from_millis(250);
const HELLO_LIMIT: Duration = Duration::from_secs(5);
/// How often a viewer checks that it is still the one, and still paired.
const CHECK: Duration = Duration::from_millis(500);
/// Without a word from the session for this long, it is gone: as long as an
/// iPad waits. It sends a heartbeat every second, through restarts too.
const HOST_SILENT: Duration = Duration::from_secs(8);
/// How long the page gets to hear why it ended.
const LINGER: Duration = Duration::from_millis(500);

/// What the page says every second while it shows the picture.
#[derive(Deserialize)]
struct Word {
    /// Milliseconds on the page's clock, as in its input.
    time: u64,
    /// Pictures decoded so far.
    #[serde(default)]
    decoded: u32,
}

/// How a viewer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// The browser left.
    Left,
    /// The PC ended it, for the reason the page has words for.
    Told(&'static str),
}

/// Runs one browser's connection to its end.
pub(super) async fn run(
    mut peer: Peer,
    mut ticket: Ticket,
    shared: SharedControl,
    mut shutdown: watch::Receiver<bool>,
) {
    let login = tokio::select! {
        biased;
        _ = shutdown.changed() => None,
        _ = ticket.lost() => None,
        login = hear_login(&mut peer) => login.filter(|_| ticket.logging_in()),
    };
    let entered = match login {
        None => Ok(None),
        Some(login) => tokio::select! {
            biased;
            _ = shutdown.changed() => Ok(None),
            entered = enter(&mut peer, &shared, &login) => entered,
        },
    };
    // Paired, or turned away: either way its place is free.
    drop(ticket);
    let mut linger = LINGER;
    match entered {
        Ok(Some(mut viewer)) => {
            match PacingClock::new() {
                Ok(clock) => peer.pace_with(clock),
                Err(error) => warn!(%error, "Sending to a browser without pacing"),
            }
            let end = tokio::select! {
                biased;
                _ = shutdown.changed() => End::Told("stopped"),
                end = viewer.run(&mut peer) => end,
            };
            info!(peer = %viewer.link.peer(), ?end, "A browser's view ended");
            viewer
                .send(ControlMessage::Bye(ByeReason::UserDisconnect))
                .await;
            drop(viewer);
            if let End::Told(reason) = end {
                peer.tell(&json!({ "ended": reason }));
            }
        }
        Ok(None) => linger = Duration::ZERO,
        Err(refusal) => {
            debug!(reason = refusal.code(), "A browser was turned away");
            peer.tell(&json!({ "error": refusal.code() }));
        }
    }
    peer.close(linger).await;
}

/// The page's login. None if the browser left or never sent it.
async fn hear_login(peer: &mut Peer) -> Option<Vec<u8>> {
    let login = timeout(LOGIN_LIMIT, async {
        loop {
            match peer.next().await {
                PeerEvent::Session(message) => break Some(message),
                PeerEvent::Closed => break None,
                _ => {}
            }
        }
    });
    login.await.ok().flatten()
}

/// Asks the session to let the browser in. None if the browser left.
async fn enter(
    peer: &mut Peer,
    shared: &SharedControl,
    login: &[u8],
) -> Result<Option<Viewer>, Refusal> {
    let mut login: Login = serde_json::from_slice(login).map_err(|_| Refusal::BadRequest)?;
    login.audio &= peer.has_audio();
    let token = shared.pairing.lock().ack_token();
    let attempt = login.attempt(&token, shared.effective_fps())?;
    let mut link = shared.browsers.open();
    let Some(ack) = timeout(HELLO_LIMIT, greet(peer, &mut link, &attempt))
        .await
        .map_err(|_| Refusal::NoAnswer)?
    else {
        return Ok(None);
    };
    if ack.status != HelloStatus::Ok {
        return Err(Refusal::from_status(ack.status));
    }
    let saved = attempt.credential(&token).filter(|_| login.remember);
    peer.tell(&json!({ "ready": true, "saved": saved }));
    let mut viewer = Viewer::new(ack.session_id, link, shared.clone(), token, login.input);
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
            outgoing = link.receive() => {
                let Outgoing::Datagram(datagram) = outgoing else { continue };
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

/// A paired browser with a session.
struct Viewer {
    session_id: u32,
    link: BrowserLink,
    shared: SharedControl,
    /// The pairing it came in with. The view lasts only as long.
    token: [u8; 16],
    input: bool,
    sequence: u32,
    feed: VideoFeed,
    audio: AudioClock,
    reports: Reports,
    page_heard: Option<Instant>,
    host_heard: Instant,
}

impl Viewer {
    fn new(
        session_id: u32,
        link: BrowserLink,
        shared: SharedControl,
        token: [u8; 16],
        input: bool,
    ) -> Self {
        Self {
            session_id,
            link,
            shared,
            token,
            input,
            sequence: 1,
            feed: VideoFeed::new(session_id, now()),
            audio: AudioClock::default(),
            reports: Reports::default(),
            page_heard: None,
            host_heard: now(),
        }
    }

    async fn run(&mut self, peer: &mut Peer) -> End {
        let mut check = interval(CHECK);
        loop {
            let request_due = self.feed.request_due();
            tokio::select! {
                biased;
                outgoing = self.link.receive() => match outgoing {
                    Outgoing::Picture(picture) => self.show(peer, picture),
                    Outgoing::Datagram(datagram) => {
                        if let Some(end) = self.hear_host(peer, &datagram) {
                            return end;
                        }
                    }
                },
                _ = sleep_until(request_due.unwrap_or_else(now).into()), if request_due.is_some() => {
                    if let Some(request) = self.feed.request(now()) {
                        self.send(ControlMessage::KeyframeRequest(request)).await;
                    }
                }
                _ = check.tick() => if let Some(end) = self.over() { return end },
                event = peer.next() => match event {
                    PeerEvent::Session(message) => self.hear_page(&message).await,
                    PeerEvent::Input(message) => self.relay(&message).await,
                    PeerEvent::NeedsKeyframe => self.feed.browser_needs_keyframe(now()),
                    PeerEvent::Report(rtcp) => {
                        let report = self.reports.receiver_report(rtcp);
                        self.send(ControlMessage::ReceiverReport(report)).await;
                    }
                    PeerEvent::Closed => return End::Left,
                },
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
        self.reports.follow(picture.stream_epoch);
        if !peer.send_video(time, picture.captured, picture.data) {
            self.feed.lost(now);
        }
    }

    /// One control or audio datagram from the session. Some once it is over.
    fn hear_host(&mut self, peer: &mut Peer, datagram: &[u8]) -> Option<End> {
        if let Some((header, opus)) = audio::packet(datagram, self.session_id) {
            peer.send_audio(self.audio.at(&header), opus);
            return None;
        }
        let (header, message) = parse_control(datagram).ok()?;
        if header.session_id != self.session_id {
            return None;
        }
        self.host_heard = now();
        let ControlMessage::Bye(reason) = message else {
            return None;
        };
        Some(End::Told(match reason {
            // As an iPad hears it: Stop on the PC, or the app quit.
            ByeReason::UserDisconnect | ByeReason::HostShuttingDown => "stopped",
            ByeReason::HostSleeping => "sleeping",
            ByeReason::HostPoweringOff => "powering_off",
            // It went silent, or a restart took too long: connecting again
            // may well work.
            _ => "reconnect",
        }))
    }

    /// The page still shows the picture. Only that, its input and the
    /// browser's reports count as signs of life.
    async fn hear_page(&mut self, message: &[u8]) {
        let Ok(word) = serde_json::from_slice::<Word>(message) else {
            return;
        };
        let now = now();
        let since = self
            .page_heard
            .replace(now)
            .map_or(Duration::ZERO, |last| now.saturating_duration_since(last));
        self.reports.decoded(word.decoded, since);
        let t1_us = input::page_time_us(word.time);
        self.send(ControlMessage::Ping(Ping { t1_us })).await;
    }

    async fn relay(&mut self, message: &[u8]) {
        if !self.input {
            return;
        }
        // The number only has to differ from the last events'.
        if let Some(event) = input::parse(message, self.sequence.wrapping_add(1)) {
            self.send(ControlMessage::InputEvent(event)).await;
        }
    }

    /// Whether the view is over without the session having said so.
    fn over(&self) -> Option<End> {
        if self.shared.pairing.lock().ack_token() != self.token {
            return Some(End::Told("pairing_changed"));
        }
        let session = self.shared.session.lock().session_id();
        if session.is_some_and(|session| session != self.session_id) {
            return Some(End::Told("replaced"));
        }
        let silent = now().saturating_duration_since(self.host_heard);
        (silent >= HOST_SILENT).then_some(End::Told("no_answer"))
    }
}
