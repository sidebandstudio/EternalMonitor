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
use str0m::stats::MediaEgressStats;
use str0m::{Candidate, Event, Input, Output, Rtc, RtcError};
use tokio::net::UdpSocket;
use tracing::debug;

use super::report::RtcpReport;
use crate::transport::pacer::{FramePacer, PacingClock};
use crate::transport::session::REPORT_INTERVAL_MS;

/// The data channels the page opens: its login, then a word every second
/// that it still shows the picture; and its input.
const SESSION_CHANNEL: &str = "session";
const INPUT_CHANNEL: &str = "input";
/// The longest message the page sends on either.
const MAX_MESSAGE: u32 = 1024;

/// Video packets kept for repairs: 300 ms at 50 Mbps.
const REPAIR_PACKETS: usize = 2048;
/// Packets that may wait for the socket. Past this, pictures are left out.
const MAX_BACKLOG: usize = 2048;
/// How often the browser's receiver reports are passed on, at most: as often
/// as an iPad reports. Browsers send between one and several a second.
const REPORT_EVERY: Duration = Duration::from_millis(REPORT_INTERVAL_MS as u64);
/// No packet is longer; a longer one loses its end and is then ignored.
const MAX_DATAGRAM: usize = 2000;

/// Constrained baseline, the profile every encoder here is set to.
const BASELINE: u32 = 0x42_e0;
const H264_IN_SDP: &str = " H264/90000";

pub(super) struct Peer {
    rtc: Rtc,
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
    /// The payload type of repairs, and how many were sent.
    repair: Option<Pt>,
    repairs: u64,
    last_report: Option<RtcpReport>,
    pacing: Option<PacingClock>,
    pacer: Option<FramePacer>,
    buffer: Box<[u8; MAX_DATAGRAM]>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum PeerEvent {
    /// A message on the session channel.
    Session(Vec<u8>),
    /// A message on the input channel.
    Input(Vec<u8>),
    NeedsKeyframe,
    Report(RtcpReport),
    /// The browser closed the connection, or it broke. Nothing follows.
    Closed,
}

/// Why an offer gets no answer.
#[derive(Debug)]
pub(super) enum OfferError {
    Malformed(String),
    /// The browser plays no H.264, or asked for no video.
    NoH264,
    Io(std::io::Error),
}

impl Peer {
    /// Answers a browser's offer from a new socket on `ip`, the address the
    /// browser reached the page at. Returns the answer's JSON.
    pub fn answer(offer: &str, ip: Ipv4Addr) -> Result<(Self, Vec<u8>), OfferError> {
        let malformed = |error: &dyn std::fmt::Display| OfferError::Malformed(error.to_string());
        let offer = SdpOffer::from_sdp_string(offer).map_err(|error| malformed(&error))?;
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
            .set_stats_interval(Some(REPORT_EVERY))
            .set_send_buffer_video(REPAIR_PACKETS)
            .set_sctp_max_message_size(MAX_MESSAGE)
            .build(now);
        let candidate = Candidate::host(local, "udp").map_err(|error| malformed(&error))?;
        rtc.add_local_candidate(candidate);
        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|error| malformed(&error))?;
        // The answer lists what both sides have.
        if !answer.to_sdp_string().contains(H264_IN_SDP) {
            return Err(OfferError::NoH264);
        }
        let answer = serde_json::to_vec(&answer).map_err(|error| malformed(&error))?;

        let mut peer = Self {
            rtc,
            socket,
            local,
            deadline: now,
            outbox: VecDeque::new(),
            events: VecDeque::new(),
            session: None,
            input: None,
            video: None,
            audio: None,
            repair: None,
            repairs: 0,
            last_report: None,
            pacing: None,
            pacer: None,
            buffer: Box::new([0; MAX_DATAGRAM]),
        };
        peer.drain().map_err(|error| malformed(&error))?;
        Ok((peer, answer))
    }

    /// Spreads each large picture's packets, as the native stream does.
    pub fn pace_with(&mut self, clock: PacingClock) {
        self.pacing = Some(clock);
    }

    pub fn has_audio(&self) -> bool {
        self.audio.is_some()
    }

    /// Runs the connection until something happens on it. Cancel safe.
    pub async fn next(&mut self) -> PeerEvent {
        loop {
            self.flush().await;
            if let Some(event) = self.events.pop_front() {
                return event;
            }
            if !self.rtc.is_alive() {
                return PeerEvent::Closed;
            }
            let received = tokio::select! {
                biased;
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
        let sent = channel.write(false, message.to_string().as_bytes());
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
        let Some((mid, pt)) = self.audio else { return };
        let Some(writer) = self.rtc.writer(mid) else {
            return;
        };
        let time = MediaTime::new(time, Frequency::FORTY_EIGHT_KHZ);
        let written = writer.write(pt, now(), time, opus);
        if let Err(error) = written.and_then(|()| self.drain()) {
            debug!(%error, "Could not send a browser audio");
        }
    }

    /// Closes the connection. The page closes its end once told why; it gets
    /// `linger` for that.
    pub async fn close(mut self, linger: Duration) {
        let left = async { while self.next().await != PeerEvent::Closed {} };
        if tokio::time::timeout(linger, left).await.is_err() {
            let closing = self.rtc.close();
            if closing.and_then(|()| self.drain()).is_ok() {
                self.pacer = None;
                self.flush().await;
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
                    self.repairs += u64::from(self.is_repair(&datagram.contents));
                    self.outbox.push_back(datagram);
                }
                Output::Event(event) => self.note(event),
            }
        }
    }

    fn note(&mut self, event: Event) {
        match event {
            Event::MediaAdded(media) => {
                let Some((payload, repair)) = self.payload_types(media.mid, media.kind) else {
                    return;
                };
                match media.kind {
                    MediaKind::Video if self.video.is_none() => {
                        self.video = Some((media.mid, payload));
                        self.repair = repair;
                    }
                    MediaKind::Audio if self.audio.is_none() => {
                        self.audio = Some((media.mid, payload));
                    }
                    _ => {}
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
            Event::MediaEgressStats(stats) if self.is_video(stats.mid) => {
                self.note_report(&stats);
            }
            Event::IceConnectionStateChange(state) => {
                debug!(?state, "A browser's connection changed");
            }
            Event::Closed => self.events.push_back(PeerEvent::Closed),
            _ => {}
        }
    }

    /// An RTP packet's payload type is in the clear.
    fn is_repair(&self, datagram: &[u8]) -> bool {
        let rtp = datagram.first().is_some_and(|first| first >> 6 == 2);
        rtp && self.repair.map(|pt| *pt) == datagram.get(1).map(|second| second & 0x7f)
    }

    fn is_video(&self, mid: Mid) -> bool {
        self.video.is_some_and(|(video, _)| video == mid)
    }

    /// How the browser wants the codec sent, and its repairs: for H.264, in
    /// the profile it is encoded in if the browser offers that, and never one
    /// unit a packet.
    fn payload_types(&mut self, mid: Mid, kind: MediaKind) -> Option<(Pt, Option<Pt>)> {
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
            .map(|payload| (payload.pt(), payload.resend()))
    }

    /// Passes on a receiver report that is news.
    fn note_report(&mut self, stats: &MediaEgressStats) {
        let Some(remote) = &stats.remote else { return };
        let report = RtcpReport {
            highest_packet: *remote.maximum_sequence_number,
            lost: remote.packets_lost,
            jitter: remote.jitter,
            rtt: stats.rtt,
            nacks: stats.nacks,
            repairs: self.repairs,
        };
        let known = self.last_report.is_some_and(|last| {
            (last.highest_packet, last.lost) == (report.highest_packet, report.lost)
        });
        if !known {
            self.last_report = Some(report);
            self.events.push_back(PeerEvent::Report(report));
        }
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
