//! One browser's WebRTC connection: its UDP socket, and the protocol state
//! of `str0m`, which does no I/O and starts no tasks of its own. The browser's
//! task drives it through [`Peer::next`]; dropping it frees all it holds.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use str0m::change::SdpOffer;
use str0m::channel::ChannelId;
use str0m::format::Codec;
use str0m::media::{Frequency, MediaKind, MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive, Transmit};
use str0m::rtp::Extension;
use str0m::{Candidate, Event, Input, Output, Rtc, RtcError};
use tokio::net::UdpSocket;
use tracing::debug;

use crate::transport::pacer::{FramePacer, PacingClock};

/// The data channels the page opens: its login, then a word every second
/// that it still shows the picture; and its input.
const SESSION_CHANNEL: &str = "session";
const INPUT_CHANNEL: &str = "input";
/// The longest message the page sends on either.
const MAX_MESSAGE: u32 = 1024;

/// Video packets kept for repairs: 300 ms at 50 Mbps.
const REPAIR_PACKETS: usize = 2048;
/// Packets that may still wait for the socket when the next picture or audio
/// comes. With more, it is left out, so what waits never exceeds this and one
/// picture, which the transport limits to 4 MiB.
const MAX_BACKLOG: usize = 512;
/// How long the page gets to hear why it ended, and close its end.
const LINGER: Duration = Duration::from_millis(500);
/// How long the connection's own goodbye may take to leave.
const FAREWELL: Duration = Duration::from_millis(100);
/// No packet is longer; a longer one loses its end and is then ignored.
const MAX_DATAGRAM: usize = 2000;

/// Constrained baseline, the profile every encoder here is set to.
const BASELINE: u32 = 0x42_e0;

pub(super) struct Peer {
    rtc: Rtc,
    end: Option<tokio::sync::watch::Receiver<bool>>,
    socket: UdpSocket,
    local: SocketAddr,
    /// When the protocol next needs a look at the clock.
    deadline: Instant,
    outbox: VecDeque<Transmit>,
    events: VecDeque<PeerEvent>,
    session: Option<ChannelId>,
    input: Option<ChannelId>,
    video: Option<(Mid, Pt)>,
    audio: Option<(Mid, Pt)>,
    /// Video packets sent, without those sent again.
    video_packets: u64,
    pacing: Option<PacingClock>,
    pacer: Option<FramePacer>,
    buffer: Box<[u8; MAX_DATAGRAM]>,
}

#[derive(PartialEq, Eq)]
pub(super) enum PeerEvent {
    /// A message on the session channel.
    Session(Vec<u8>),
    /// A message on the input channel.
    Input(Vec<u8>),
    NeedsKeyframe,
    /// The browser closed the connection, or it broke. Nothing follows.
    Closed,
}

/// Why an offer gets no answer.
pub(super) enum OfferError {
    /// Its text isn't kept, nor what is wrong with it, which quotes it.
    Malformed,
    Io(std::io::Error),
}

impl From<RtcError> for OfferError {
    fn from(_: RtcError) -> Self {
        Self::Malformed
    }
}

impl Peer {
    /// Answers a browser's offer from a new socket on `ip`, the address the
    /// browser reached the page at. Returns the answer's JSON.
    pub fn answer(offer: &str, ip: Ipv4Addr) -> Result<(Self, Vec<u8>), OfferError> {
        let offer = SdpOffer::from_sdp_string(offer).map_err(|_| OfferError::Malformed)?;
        let socket = crate::transport::bind_stream_socket(SocketAddr::from((ip, 0)))
            .and_then(UdpSocket::from_std)
            .map_err(OfferError::Io)?;
        let local = socket.local_addr().map_err(OfferError::Io)?;

        let now = now();
        let mut rtc = Rtc::builder()
            // The browser reaches this one address; the PC only answers.
            .set_ice_lite(true)
            .clear_codecs()
            .enable_h264(true)
            .enable_opus(true, false)
            .clear_extension_map()
            .set_extension(4, Extension::RtpMid)
            .set_extension(5, Extension::PlayoutDelay)
            .set_send_buffer_video(REPAIR_PACKETS)
            .set_sctp_max_message_size(MAX_MESSAGE)
            .build(now);
        let candidate = Candidate::host(local, "udp").map_err(|_| OfferError::Malformed)?;
        rtc.add_local_candidate(candidate);
        let answer = rtc.sdp_api().accept_offer(offer)?;
        let answer = serde_json::to_vec(&answer).map_err(|_| OfferError::Malformed)?;

        let mut peer = Self {
            rtc,
            end: None,
            socket,
            local,
            deadline: now,
            outbox: VecDeque::new(),
            events: VecDeque::new(),
            session: None,
            input: None,
            video: None,
            audio: None,
            video_packets: 0,
            pacing: None,
            pacer: None,
            buffer: Box::new([0; MAX_DATAGRAM]),
        };
        peer.drain()?;
        Ok((peer, answer))
    }

    pub fn follow(&mut self, end: tokio::sync::watch::Receiver<bool>) {
        self.end = Some(end);
    }

    /// Spreads each large picture's packets, as the native stream does.
    pub fn pace_with(&mut self, clock: PacingClock) {
        self.pacing = Some(clock);
    }

    /// Moves the socket to the runtime this is called on, so that one alone
    /// wakes it.
    pub fn settle_here(self) -> std::io::Result<Self> {
        let socket = UdpSocket::from_std(self.socket.into_std()?)?;
        Ok(Self { socket, ..self })
    }

    /// The PC's address this browser is connected to.
    pub fn local_ip(&self) -> std::net::IpAddr {
        self.local.ip()
    }

    /// Whether the browser takes H.264 as the PC can send it. Known once it
    /// is connected.
    pub fn takes_video(&self) -> bool {
        self.video.is_some()
    }

    pub fn takes_audio(&self) -> bool {
        self.audio.is_some()
    }

    /// Video packets sent so far, without those sent again.
    pub fn video_packets(&self) -> u64 {
        self.video_packets
    }

    /// Runs the connection until something happens on it. Cancel safe.
    pub async fn next(&mut self) -> PeerEvent {
        loop {
            if self.end.as_ref().is_some_and(|end| *end.borrow()) {
                return PeerEvent::Closed;
            }
            self.flush().await;
            if let Some(event) = self.events.pop_front() {
                return event;
            }
            if !self.rtc.is_alive() {
                return PeerEvent::Closed;
            }
            let received = tokio::select! {
                biased;
                _ = async {
                    match self.end.as_mut() {
                        Some(end) => { let _ = end.changed().await; }
                        None => std::future::pending::<()>().await,
                    }
                } => return PeerEvent::Closed,
                received = self.socket.recv_from(&mut self.buffer[..]) => Some(received),
                _ = tokio::time::sleep_until(self.deadline.into()) => None,
            };
            let input = match received {
                None => Input::Timeout(now()),
                Some(Ok((len, source))) => {
                    let Ok(contents) = self.buffer[..len].try_into() else {
                        continue;
                    };
                    let input = Input::Receive(
                        now(),
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: self.local,
                            contents,
                        },
                    );
                    if !self.rtc.accepts(&input) {
                        continue;
                    }
                    input
                }
                Some(Err(error)) => {
                    debug!(%error, "A browser's socket failed");
                    return PeerEvent::Closed;
                }
            };
            let handled = self.rtc.handle_input(input);
            if let Err(error) = handled.and_then(|()| self.drain()) {
                debug!(%error, "A browser's connection failed");
                return PeerEvent::Closed;
            }
        }
    }

    /// Sends the page a message. It leaves with the next [`Self::next`].
    pub fn tell(&mut self, message: &serde_json::Value) {
        let Some(mut channel) = self.session.and_then(|id| self.rtc.channel(id)) else {
            return;
        };
        let ready = (message.get("ready") == Some(&serde_json::Value::Bool(true)))
            .then(|| super::door::ACCESS.try_with(|access| access.ready()).ok())
            .flatten();
        let sent = channel.write(
            false,
            ready.as_ref().unwrap_or(message).to_string().as_bytes(),
        );
        if let Err(error) = sent.and_then(|_| self.drain()) {
            debug!(%error, "Could not answer a browser");
        }
    }

    /// Queues one access unit at `time`, in RTP clock ticks. False if it was
    /// left out, so the browser needs a keyframe.
    pub fn send_video(&mut self, time: u64, captured: Instant, data: Vec<u8>) -> bool {
        let Some((mid, pt)) = self.video else {
            return false;
        };
        if self.outbox.len() > MAX_BACKLOG {
            return false;
        }
        let Some(writer) = self.rtc.writer(mid) else {
            return false;
        };
        let written = writer
            // Show it at once. Sent only to a browser that takes the hint.
            .playout_delay(MediaTime::ZERO, MediaTime::ZERO)
            .write(pt, captured, MediaTime::from_90khz(time), data);
        if let Err(error) = written.and_then(|()| self.drain()) {
            debug!(%error, "Could not send a browser a picture");
            return false;
        }
        self.pacer = Some(FramePacer::new(self.outbox.len(), now()));
        true
    }

    /// Queues one Opus packet at `time`, in samples.
    pub fn send_audio(&mut self, time: u64, opus: &[u8]) {
        let Some((mid, pt)) = self.audio.filter(|_| self.outbox.len() <= MAX_BACKLOG) else {
            return;
        };
        let Some(writer) = self.rtc.writer(mid) else {
            return;
        };
        let time = MediaTime::new(time, Frequency::FORTY_EIGHT_KHZ);
        let written = writer.write(pt, now(), time, opus);
        if let Err(error) = written.and_then(|()| self.drain()) {
            debug!(%error, "Could not send a browser audio");
        }
    }

    /// Closes the connection, after telling the page why if it is to know.
    pub async fn close(mut self, last_words: Option<serde_json::Value>) {
        // What still waits is for a view that is over.
        self.outbox.clear();
        let last_words = if self.end.take().is_some_and(|end| *end.borrow()) {
            Some(serde_json::json!({"ended":"pairing_changed"}))
        } else {
            last_words
        };
        let linger = match last_words {
            Some(words) => {
                self.tell(&words);
                LINGER
            }
            None => Duration::ZERO,
        };
        let left = async { while self.next().await != PeerEvent::Closed {} };
        if tokio::time::timeout(linger, left).await.is_err() {
            let closing = self.rtc.close();
            if closing.and_then(|()| self.drain()).is_ok() {
                self.pacer = None;
                let _ = tokio::time::timeout(FAREWELL, self.flush()).await;
            }
        }
    }

    /// Takes everything the protocol has to say after a change, which it
    /// needs before the next.
    fn drain(&mut self) -> Result<(), RtcError> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(at) => {
                    self.deadline = at;
                    return Ok(());
                }
                Output::Transmit(datagram) => {
                    self.video_packets += u64::from(self.is_first_sent_video(&datagram.contents));
                    self.outbox.push_back(datagram);
                }
                Output::Event(event) => self.note(event),
            }
        }
    }

    fn note(&mut self, event: Event) {
        match event {
            Event::MediaAdded(media) => {
                let payload = self.payload_type(media.mid, media.kind);
                let track = match media.kind {
                    MediaKind::Video => &mut self.video,
                    MediaKind::Audio => &mut self.audio,
                };
                if let (None, Some(payload)) = (&track, payload) {
                    *track = Some((media.mid, payload));
                }
            }
            Event::ChannelOpen(id, label) => match label.as_str() {
                SESSION_CHANNEL => {
                    self.session.get_or_insert(id);
                }
                INPUT_CHANNEL => {
                    self.input.get_or_insert(id);
                }
                _ => {}
            },
            Event::ChannelData(message) if Some(message.id) == self.session => {
                self.events.push_back(PeerEvent::Session(message.data));
            }
            Event::ChannelData(message) if Some(message.id) == self.input => {
                self.events.push_back(PeerEvent::Input(message.data));
            }
            Event::ChannelClose(id) if [self.session, self.input].contains(&Some(id)) => {
                self.events.push_back(PeerEvent::Closed);
            }
            Event::KeyframeRequest(request) if self.is_video(request.mid) => {
                self.events.push_back(PeerEvent::NeedsKeyframe);
            }
            Event::IceConnectionStateChange(state) => {
                debug!(?state, "A browser's connection changed");
            }
            Event::Closed => self.events.push_back(PeerEvent::Closed),
            _ => {}
        }
    }

    /// An RTP packet's payload type is in the clear, and repairs have their
    /// own.
    fn is_first_sent_video(&self, datagram: &[u8]) -> bool {
        let rtp = datagram.first().is_some_and(|first| first >> 6 == 2);
        let payload = datagram.get(1).map(|second| second & 0x7f);
        rtp && self.video.is_some_and(|(_, video)| payload == Some(*video))
    }

    fn is_video(&self, mid: Mid) -> bool {
        self.video.is_some_and(|(video, _)| video == mid)
    }

    /// How the browser wants the codec sent: for H.264, in the profile it is
    /// encoded in if the browser offers that, and never one unit a packet.
    fn payload_type(&mut self, mid: Mid, kind: MediaKind) -> Option<Pt> {
        let writer = self.rtc.writer(mid)?;
        let codec = match kind {
            MediaKind::Video => Codec::H264,
            MediaKind::Audio => Codec::Opus,
        };
        let payloads = writer.payload_params().filter(|payload| {
            let spec = payload.spec();
            spec.codec == codec
                && (codec != Codec::H264 || spec.format.packetization_mode == Some(1))
        });
        payloads
            .min_by_key(|payload| {
                let profile = payload.spec().format.profile_level_id;
                profile.map(|id| id >> 8) != Some(BASELINE)
            })
            .map(|payload| payload.pt())
    }

    /// Sends what waits. Cancel safe: a datagram leaves the queue once sent.
    async fn flush(&mut self) {
        while let Some(datagram) = self.outbox.front() {
            match self
                .socket
                .try_send_to(&datagram.contents, datagram.destination)
            {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if self.socket.writable().await.is_ok() {
                        continue;
                    }
                }
                // Lost here is lost on the way: the browser asks again.
                Err(error) => debug!(%error, "A browser's packet was not sent"),
                Ok(_) => {}
            }
            self.outbox.pop_front();
            if let (Some(clock), Some(pacer)) = (&self.pacing, &mut self.pacer) {
                let pause = pacer.after_send(now());
                if !pause.is_zero() {
                    clock.wait(pause).await;
                }
            }
        }
        self.pacer = None;
    }
}

pub(super) fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A browser whose packets do not leave: what waits for it stops growing.
    #[tokio::test]
    async fn a_browser_that_falls_behind_is_sent_no_more_media() {
        let mut rtc = Rtc::builder().build(now());
        let mut change = rtc.sdp_api();
        change.add_channel(SESSION_CHANNEL.into());
        let offer = change.apply().unwrap().0.to_sdp_string();
        let Ok((mut peer, _)) = Peer::answer(&offer, Ipv4Addr::LOCALHOST) else {
            panic!("no answer");
        };
        // Tracks as if connected; what would be written is not looked at.
        peer.video = Some(("v".into(), 108.into()));
        peer.audio = Some(("a".into(), 111.into()));
        let waits = |peer: &Peer| peer.outbox.len();
        for _ in 0..=MAX_BACKLOG {
            peer.outbox.push_back(Transmit {
                proto: Protocol::Udp,
                source: peer.local,
                destination: peer.local,
                contents: vec![0x80; 1200].into(),
            });
        }
        assert!(!peer.send_video(0, now(), vec![0x65; 100_000]));
        peer.send_audio(0, &[0xf8; 100]);
        assert_eq!(waits(&peer), MAX_BACKLOG + 1);
        // Closing leaves all of it behind.
        let started = now();
        peer.close(None).await;
        assert!(started.elapsed() < Duration::from_millis(500));
    }
}
