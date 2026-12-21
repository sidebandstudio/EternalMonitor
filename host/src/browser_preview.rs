use crate::{control::SharedControl, encoder::NALUnit, transport::link::PeerId};
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use crate::pairing::{parse_token, token_hex};
use axum::{
    extract::State,
    http::StatusCode,
    response::Html,
    routing::{get, post},
    Json, Router,
};
use eternal_wire::v2::audio::AudioHeader;
use eternal_wire::v2::control::{
    encode_control, parse_control, ByeReason, ControlMessage, Hello2, HelloStatus, InputEvent,
    Ping, CAP_DECODE_H264, FEATURE_STANDBY_STATUS, FEATURE_WANTS_AUDIO, FEATURE_WANTS_INPUT,
};
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio::{
    net::{TcpListener, UdpSocket},
    sync::{mpsc, Semaphore},
    time::{self, Instant},
};
use webrtc::{
    api::{
        interceptor_registry::register_default_interceptors,
        media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS},
        APIBuilder,
    },
    data_channel::RTCDataChannel,
    interceptor::registry::Registry,
    media::Sample,
    peer_connection::{
        configuration::RTCConfiguration, peer_connection_state::RTCPeerConnectionState,
        sdp::session_description::RTCSessionDescription, RTCPeerConnection,
    },
    rtcp::payload_feedbacks::{
        full_intra_request::FullIntraRequest, picture_loss_indication::PictureLossIndication,
    },
    rtp::{
        codecs::h264::H264Payloader,
        extension::{playout_delay_extension::PlayoutDelayExtension, HeaderExtension},
        packet::Packet,
        packetizer::{new_packetizer, Packetizer},
        sequence::new_random_sequencer,
    },
    rtp_transceiver::{
        rtp_codec::{RTCRtpCodecCapability, RTCRtpHeaderExtensionCapability, RTPCodecType},
        rtp_sender::RTCRtpSender,
    },
    track::track_local::{
        track_local_static_rtp::TrackLocalStaticRTP,
        track_local_static_sample::TrackLocalStaticSample,
    },
};

type Error = Box<dyn std::error::Error + Send + Sync>;
type HttpError = (StatusCode, String);

#[derive(Clone)]
struct Preview {
    host: SocketAddr,
    shared: SharedControl,
    viewer: Arc<Semaphore>,
}

#[derive(Deserialize)]
struct Offer {
    #[serde(default)]
    input: bool,
    sdp: String,
    #[serde(default)]
    audio: bool,
    width: u16,
    height: u16,
}

pub(crate) struct VideoFrame {
    pub session_id: u32,
    pub stream_epoch: u32,
    pub nal: NALUnit,
}

#[derive(Clone, Default)]
pub(crate) struct VideoRoute {
    active: Arc<parking_lot::Mutex<Option<Subscription>>>,
}

struct Subscription {
    peer: PeerId,
    sender: mpsc::Sender<VideoFrame>,
}

struct Viewer {
    route: VideoRoute,
    frames: mpsc::Receiver<VideoFrame>,
}

impl VideoRoute {
    fn subscribe(&self, peer: PeerId) -> Viewer {
        let (sender, frames) = mpsc::channel(2);
        *self.active.lock() = Some(Subscription { peer, sender });
        Viewer {
            route: self.clone(),
            frames,
        }
    }

    pub(crate) fn sender(&self, peer: PeerId) -> Option<mpsc::Sender<VideoFrame>> {
        self.active
            .lock()
            .as_ref()
            .filter(|sub| sub.peer == peer)
            .map(|sub| sub.sender.clone())
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        // The single-viewer permit covers this subscription's lifetime.
        self.route.active.lock().take();
    }
}

pub fn start(
    ip: Ipv4Addr,
    port: u16,
    shared: SharedControl,
) -> std::io::Result<tokio::runtime::Runtime> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let listen = SocketAddr::from((ip, 8787));
    let listener = runtime.block_on(TcpListener::bind(listen))?;
    let control_ip = if ip.is_unspecified() {
        Ipv4Addr::LOCALHOST
    } else {
        ip
    };
    let state = Preview {
        host: SocketAddr::from((control_ip, port)),
        shared,
        viewer: Arc::new(Semaphore::new(1)),
    };
    let router = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("browser_preview.html")) }),
        )
        .route("/offer", post(offer))
        .with_state(state);
    tracing::info!(%listen, "Browser preview ready");
    runtime.spawn(async move {
        if let Err(error) = axum::serve(listener, router).await {
            tracing::error!(%error, "Browser preview stopped");
        }
    });
    Ok(runtime)
}

async fn offer(
    State(state): State<Preview>,
    Json(request): Json<Offer>,
) -> Result<Json<RTCSessionDescription>, HttpError> {
    let permit = state.viewer.clone().try_acquire_owned().map_err(|_| {
        (
            StatusCode::CONFLICT,
            "A browser is already connected.".into(),
        )
    })?;
    if !(320..=8192).contains(&request.width) || !(320..=8192).contains(&request.height) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Unsupported screen dimensions.".into(),
        ));
    }
    if request.input && !state.shared.pairing.lock().required {
        return Err((
            StatusCode::FORBIDDEN,
            "Enable pairing on Windows to use input.".into(),
        ));
    }
    let (peer, track, sender, audio, answer) = negotiate(request.sdp, request.audio)
        .await
        .map_err(internal)?;
    let (mut login_rx, input_rx) = listen_channels(&peer, request.input);
    tokio::spawn(async move {
        let _permit = permit;
        // Never start capture or accept input before the session has authenticated.
        let Ok(Some((channel, login))) =
            time::timeout(Duration::from_secs(12), login_rx.recv()).await
        else {
            let _ = peer.close().await;
            return;
        };
        drop(login_rx);
        let mut client = match ControlClient::connect(
            state.host,
            state.shared,
            &login,
            request.width,
            request.height,
            request.input,
            request.audio,
        )
        .await
        {
            Ok(client) => client,
            Err(error) => {
                let _ = channel
                    .send_text(serde_json::json!({"error": error.to_string()}).to_string())
                    .await;
                time::sleep(Duration::from_millis(250)).await;
                let _ = peer.close().await;
                return;
            }
        };
        let saved = client.credential.as_deref();
        let reply = serde_json::json!({"ready": true, "saved": saved});
        if channel.send_text(reply.to_string()).await.is_err() {
            let _ = client
                .send(ControlMessage::Bye(ByeReason::UserDisconnect))
                .await;
            let _ = peer.close().await;
            return;
        }
        let (keyframe_tx, keyframe_rx) = mpsc::channel(1);
        let rtcp = tokio::spawn(read_keyframe_requests(sender, keyframe_tx));
        if let Err(error) = client
            .stream(&peer, &track, audio.as_ref(), keyframe_rx, input_rx)
            .await
        {
            eprintln!("Browser session ended: {error}");
        }
        let _ = client
            .send(ControlMessage::Bye(ByeReason::UserDisconnect))
            .await;
        let _ = peer.close().await;
        rtcp.abort();
        drop(client);
    });
    Ok(Json(answer))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Login {
    code: String,
    saved: String,
    remember: bool,
    input: bool,
    audio: bool,
}

// A browser-specific bearer credential. Resetting the PC pairing token
// invalidates every saved browser without disclosing the PC token to JS.
fn credential(token: &[u8; 16], id: &[u8; 16]) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token);
    let mut mac = ring::hmac::Context::with_key(&key);
    mac.update(b"EternalMonitor browser pairing v1");
    mac.update(id);
    let tag = mac.sign();
    let mut proof = [0; 16];
    proof.copy_from_slice(&tag.as_ref()[..16]);
    format!("{}{}", token_hex(id), token_hex(&proof))
}

fn saved_id(token: &[u8; 16], saved: &str) -> Option<[u8; 16]> {
    let id = parse_token(saved.get(..32)?)?;
    (token != &[0; 16] && bool::from(credential(token, &id).as_bytes().ct_eq(saved.as_bytes())))
        .then_some(id)
}

type LoginChannel = mpsc::Receiver<(Arc<RTCDataChannel>, Login)>;
type Inputs = mpsc::Receiver<Option<InputEvent>>;

fn listen_channels(peer: &RTCPeerConnection, enabled: bool) -> (LoginChannel, Inputs) {
    let (login_tx, login_rx) = mpsc::channel(1);
    let (input_tx, input_rx) = mpsc::channel(8);
    let input_tx = enabled.then_some(input_tx);
    peer.on_data_channel(Box::new(move |channel| {
        let login = login_tx.clone();
        let input = input_tx.clone();
        Box::pin(async move {
            if channel.label() == "pair" {
                let weak = Arc::downgrade(&channel);
                channel.on_message(Box::new(move |msg| {
                    if msg.data.len() <= 256 {
                        if let (Some(channel), Ok(request)) =
                            (weak.upgrade(), serde_json::from_slice(&msg.data))
                        {
                            let _ = login.try_send((channel, request));
                        }
                    }
                    Box::pin(async {})
                }));
                return;
            }
            let Some(tx) = input else {
                return;
            };
            if channel.label() != "input" {
                return;
            }
            let closed = tx.clone();
            channel.on_close(Box::new(move || {
                let tx = closed.clone();
                Box::pin(async move {
                    let _ = tx.send(None).await;
                })
            }));
            channel.on_message(Box::new(move |message| {
                let tx = tx.clone();
                Box::pin(async move {
                    if let Some(event) = browser_input(&message.data) {
                        let _ = tx.send(Some(event)).await;
                    }
                })
            }));
        })
    }));
    (login_rx, input_rx)
}

// A paired browser sends one small JSON tuple per event. Session identity,
// sequence numbers and timestamps are assigned by this bridge.
fn browser_input(data: &[u8]) -> Option<InputEvent> {
    use crate::input::*;
    if data.len() > 128 {
        return None;
    }
    let (kind, phase, buttons, x, y, pressure, dx, dy, key, tilt_x, tilt_y): (
        u8,
        u8,
        u8,
        u16,
        u16,
        u16,
        i16,
        i16,
        u16,
        i16,
        i16,
    ) = serde_json::from_slice(data).ok()?;
    if kind > KIND_HOVER || phase > PHASE_CANCELLED || buttons > 7 || pressure > 1000 {
        return None;
    }
    Some(InputEvent {
        input_ver: if kind == KIND_PENCIL { 2 } else { 1 },
        kind,
        phase,
        buttons,
        event_id: 0,
        x_norm: x,
        y_norm: y,
        pressure_x1000: pressure,
        scroll_dx: dx,
        scroll_dy: dy,
        keycode: key,
        modifiers: 0,
        client_time_us: 0,
        tilt_x,
        tilt_y,
    })
}

fn internal(error: Error) -> HttpError {
    eprintln!("Browser negotiation failed: {error}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Could not negotiate WebRTC.".into(),
    )
}

// Both bounds zero request immediate rendering. The track only writes the
// extension when the receiver negotiated its URI in the SDP offer.
const PLAYOUT: HeaderExtension = HeaderExtension::PlayoutDelay(PlayoutDelayExtension {
    min_delay: 0,
    max_delay: 0,
});

fn register_playout(media: &mut MediaEngine) -> Result<(), Error> {
    media.register_header_extension(
        RTCRtpHeaderExtensionCapability {
            uri: PLAYOUT.uri().into_owned(),
        },
        RTPCodecType::Video,
        None,
    )?;
    Ok(())
}

async fn negotiate(
    sdp: String,
    with_audio: bool,
) -> Result<
    (
        Arc<RTCPeerConnection>,
        Arc<TrackLocalStaticRTP>,
        Arc<RTCRtpSender>,
        Option<Arc<TrackLocalStaticSample>>,
        RTCSessionDescription,
    ),
    Error,
> {
    let mut media = MediaEngine::default();
    media.register_default_codecs()?;
    register_playout(&mut media)?;
    let registry = register_default_interceptors(Registry::new(), &mut media)?;
    let api = APIBuilder::new()
        .with_media_engine(media)
        .with_interceptor_registry(registry)
        .build();
    let peer = Arc::new(api.new_peer_connection(RTCConfiguration::default()).await?);
    let result = async {
        let track = Arc::new(TrackLocalStaticRTP::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_H264.into(),
                clock_rate: 90_000,
                sdp_fmtp_line:
                    "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f".into(),
                ..Default::default()
            },
            "screen".into(),
            "eternal-monitor".into(),
        ));
        let sender = peer.add_track(track.clone()).await?;
        let audio = if with_audio {
            let sound = Arc::new(TrackLocalStaticSample::new(
                RTCRtpCodecCapability {
                    mime_type: MIME_TYPE_OPUS.into(),
                    clock_rate: 48_000,
                    channels: 2,
                    sdp_fmtp_line: "minptime=10;useinbandfec=1;stereo=1".into(),
                    ..Default::default()
                },
                "audio".into(),
                "eternal-sound".into(),
            ));
            let audio_sender = peer.add_track(sound.clone()).await?;
            tokio::spawn(async move { while audio_sender.read_rtcp().await.is_ok() {} });
            Some(sound)
        } else {
            None
        };
        peer.set_remote_description(RTCSessionDescription::offer(sdp)?)
            .await?;
        let answer = peer.create_answer(None).await?;
        let mut gathered = peer.gathering_complete_promise().await;
        peer.set_local_description(answer).await?;
        time::timeout(Duration::from_secs(8), gathered.recv()).await?;
        let answer = peer.local_description().await.ok_or("No WebRTC answer")?;
        Ok::<_, Error>((track, sender, audio, answer))
    }
    .await;
    match result {
        Ok((track, sender, audio, answer)) => Ok((peer, track, sender, audio, answer)),
        Err(error) => {
            let _ = peer.close().await;
            Err(error)
        }
    }
}

async fn read_keyframe_requests(sender: Arc<RTCRtpSender>, tx: mpsc::Sender<()>) {
    while let Ok((packets, _)) = sender.read_rtcp().await {
        if packets.iter().any(|packet| {
            packet.as_any().is::<PictureLossIndication>()
                || packet.as_any().is::<FullIntraRequest>()
        }) {
            let _ = tx.try_send(());
        }
    }
}

struct ControlClient {
    socket: UdpSocket,
    session: u32,
    sequence: u32,
    viewer: Option<Viewer>,
    credential: Option<String>,
    shared: SharedControl,
}

impl ControlClient {
    async fn connect(
        host: SocketAddr,
        shared: SharedControl,
        login: &Login,
        width: u16,
        height: u16,
        input: bool,
        audio: bool,
    ) -> Result<Self, Error> {
        let token = shared.pairing.lock().ack_token();
        if (login.input, login.audio) != (input, audio) {
            return Err("Connection settings changed. Please reconnect.".into());
        }
        if (input || audio || login.remember) && token == [0; 16] {
            return Err("Enable Windows pairing for control, audio or saved devices.".into());
        }
        let mut id = [0u8; 16];
        let (code, auth_token) = if !login.saved.is_empty() {
            id =
                saved_id(&token, &login.saved).ok_or("Saved pairing expired. Enter a new code.")?;
            (0, token)
        } else {
            getrandom::fill(&mut id)?;
            let code = login
                .code
                .parse::<u32>()
                .ok()
                .filter(|code| login.code.len() == 6 && (1..=999999).contains(code))
                .ok_or("Enter the six-digit EternalMonitor pairing code.")?;
            (code, [0; 16])
        };
        let socket = UdpSocket::bind("0.0.0.0:0").await?;
        socket.connect(host).await?;
        // Reserve the local control address before HELLO so even the first IDR
        // takes the in-process path. Only an accepted session can send video.
        let viewer = shared
            .browser_video
            .subscribe(PeerId::udp(socket.local_addr()?));
        let mut random = [0; 4];
        getrandom::fill(&mut random).map_err(|_| "Could not generate session identity")?;
        let nonce = u32::from_ne_bytes(random[..4].try_into()?).max(1);
        let device_id = u64::from_le_bytes(id[..8].try_into()?).max(1);
        let hello = encode_control(
            0,
            1,
            &ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: nonce,
                listen_port: socket.local_addr()?.port(),
                decoder_caps: CAP_DECODE_H264,
                feature_caps: FEATURE_STANDBY_STATUS
                    | if input { FEATURE_WANTS_INPUT } else { 0 }
                    | if audio { FEATURE_WANTS_AUDIO } else { 0 },
                screen_px_w: width,
                screen_px_h: height,
                screen_pt_w: width,
                screen_pt_h: height,
                refresh_hz: shared
                    .target_fps
                    .load(std::sync::atomic::Ordering::SeqCst)
                    .clamp(1, 255) as u8,
                device_name: "Browser preview".into(),
                device_id,
                preferred_fps: 0, // Follow the host's FPS setting without a browser cap.
                auth_token,
                pairing_code: code,
            }),
        );
        let mut buffer = [0; 2048];
        let ack = time::timeout(Duration::from_secs(5), async {
            let mut resend = time::interval(Duration::from_millis(500));
            loop {
                tokio::select! {
                    _ = resend.tick() => { socket.send(&hello).await?; }
                    length = socket.recv(&mut buffer) => {
                        if let Ok((_, ControlMessage::HelloAck(ack))) = parse_control(&buffer[..length?]) {
                            if ack.client_nonce == nonce { return Ok::<_, std::io::Error>(ack); }
                        }
                    }
                }
            }
        }).await.map_err(|_| "EternalMonitor did not answer on its UDP port.")??;
        if ack.status != HelloStatus::Ok {
            return Err(format!("EternalMonitor rejected the connection: {:?}", ack.status).into());
        }
        let mut client = Self {
            socket,
            session: ack.session_id,
            sequence: 1,
            viewer: Some(viewer),
            credential: (login.remember && ack.auth_token != [0; 16])
                .then(|| credential(&ack.auth_token, &id)),
            shared,
        };
        client.send(ControlMessage::Ping(Ping { t1_us: 0 })).await?;
        Ok(client)
    }

    async fn send(&mut self, message: ControlMessage) -> std::io::Result<()> {
        self.sequence = self.sequence.wrapping_add(1);
        self.socket
            .send(&encode_control(self.session, self.sequence, &message))
            .await?;
        Ok(())
    }

    async fn stream(
        &mut self,
        peer: &RTCPeerConnection,
        track: &TrackLocalStaticRTP,
        audio: Option<&Arc<TrackLocalStaticSample>>,
        mut keyframes: mpsc::Receiver<()>,
        mut input: mpsc::Receiver<Option<InputEvent>>,
    ) -> Result<(), Error> {
        let mut packet = [0; 2048];
        let mut ticker = time::interval(Duration::from_millis(500));
        let started = Instant::now();
        let mut heard = started;
        let mut viewer = self.viewer.take().ok_or("Already streaming")?;
        let session = self.session;
        let shared = self.shared.clone();
        // Keep polling control while a large keyframe is being packetized and sent.
        let video_loop = async {
            let mut epoch = None;
            let mut awaiting_idr = true;
            let mut next_idr = started;
            let mut video = VideoRtp::new();
            loop {
                tokio::select! {
                // Request recovery immediately, then retry only while waiting for an IDR.
                _ = time::sleep_until(next_idr), if awaiting_idr => {
                    shared.force_next_idr.store(true, std::sync::atomic::Ordering::SeqCst);
                    next_idr = Instant::now() + Duration::from_millis(150);
                }
                Some(()) = keyframes.recv() => {
                    awaiting_idr = true;
                }
                frame = viewer.frames.recv() => {
                    let Some(frame) = frame else { break; };
                    if frame.session_id != session { continue; }
                    if shared.session.lock().session_id() != Some(session) { break; }
                    if epoch != Some(frame.stream_epoch) {
                        epoch = Some(frame.stream_epoch);
                        awaiting_idr = true;
                    }
                    if awaiting_idr && !frame.nal.is_keyframe { continue; }
                    awaiting_idr = false;
                    time::timeout(Duration::from_secs(2), video.send(track, frame.nal)).await??;
                }
                }
            }
            Ok::<(), Error>(())
        };
        tokio::pin!(video_loop);
        let (audio_tx, mut audio_rx) = mpsc::channel::<Sample>(3);
        let sound = async {
            if let Some(track) = audio {
                while let Some(sample) = audio_rx.recv().await {
                    track.write_sample(&sample).await?;
                }
            }
            std::future::pending::<Result<(), Error>>().await
        };
        tokio::pin!(sound);
        loop {
            tokio::select! {
                result = &mut video_loop => return result,
                result = &mut sound => return result,
                Some(event) = input.recv() => {
                    let Some(mut event) = event else { return Ok(()); };
                    if !self.shared.pairing.lock().required { return Ok(()); }
                    event.event_id = self.sequence.wrapping_add(1);
                    event.client_time_us = started.elapsed().as_micros() as u64;
                    self.send(ControlMessage::InputEvent(event)).await?;
                }
                _ = ticker.tick() => {
                    match peer.connection_state() {
                        RTCPeerConnectionState::Connected => {},
                        RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed | RTCPeerConnectionState::Disconnected => return Ok(()),
                        _ if started.elapsed() > Duration::from_secs(15) => return Ok(()),
                        _ => {}
                    }
                    if heard.elapsed() > Duration::from_secs(5) { return Ok(()); }
                    self.send(ControlMessage::Ping(Ping { t1_us: started.elapsed().as_micros() as u64 })).await?;
                }
                result = self.socket.recv(&mut packet) => {
                    let bytes = &packet[..result?];
                    if let Ok((header, message)) = parse_control(bytes) {
                        if header.session_id != self.session { continue; }
                        heard = Instant::now();
                        if matches!(message, ControlMessage::Bye(_)) { return Ok(()); }
                    } else if audio.is_some() {
                        if let Some(sample) = audio_sample(bytes, self.session) {
                            let _ = audio_tx.try_send(sample);
                        }
                    }
                }
            }
        }
    }
}

fn audio_sample(bytes: &[u8], session: u32) -> Option<Sample> {
    let (header, opus) = AudioHeader::decode(bytes).ok()?;
    (header.session_id == session).then(|| Sample {
        data: opus.to_vec().into(),
        duration: Duration::from_millis(20),
        ..Default::default()
    })
}

// A sample duration advances the *next* frame. Desktop capture is irregular,
// so advance the RTP clock before packetizing the current frame instead.
struct VideoRtp {
    packetizer: Box<dyn Packetizer + Send + Sync>,
    origin: Option<std::time::Instant>,
    ticks: u64,
}

impl VideoRtp {
    fn new() -> Self {
        // Match webrtc's sample track MTU. The bound track sets payload type and SSRC.
        let packetizer = new_packetizer(
            1200,
            0,
            0,
            Box::new(H264Payloader::default()),
            Box::new(new_random_sequencer()),
            90_000,
        );
        Self {
            packetizer: Box::new(packetizer),
            origin: None,
            ticks: 0,
        }
    }

    fn packets(&mut self, nal: NALUnit) -> Result<Vec<Packet>, Error> {
        if let Some(origin) = self.origin {
            let elapsed = nal.timestamp.saturating_duration_since(origin);
            let ticks = (elapsed.as_secs_f64() * 90_000.0).round() as u64;
            let advance = ticks.saturating_sub(self.ticks).max(1);
            self.ticks += advance;
            self.packetizer.skip_samples(advance as u32);
        } else {
            self.origin = Some(nal.timestamp);
        }
        Ok(self.packetizer.packetize(&nal.data.into(), 0)?)
    }

    async fn send(&mut self, track: &TrackLocalStaticRTP, nal: NALUnit) -> Result<(), Error> {
        for (index, packet) in self.packets(nal)?.iter().enumerate() {
            // Once per frame is sufficient, including on single-packet frames.
            let extensions: &[HeaderExtension] = if index == 0 { &[PLAYOUT] } else { &[] };
            track.write_rtp_with_extensions(packet, extensions).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(data: Vec<u8>) -> NALUnit {
        NALUnit {
            data,
            timestamp: std::time::Instant::now(),
            sequence: 1,
            encode_duration_us: 0,
            is_keyframe: true,
        }
    }

    #[test]
    fn remembered_browser_is_bound_to_pc_pairing() {
        let saved = credential(&[1; 16], &[3; 16]);
        assert_eq!(saved_id(&[1; 16], &saved), Some([3; 16]));
        assert!(saved_id(&[2; 16], &saved).is_none());
        assert!(saved_id(&[0; 16], &saved).is_none());
        assert!(saved_id(&[1; 16], &saved[..32]).is_none());
    }

    #[test]
    fn browser_events_use_native_input_format() {
        let pen = browser_input(b"[1,0,1,32768,65535,725,0,0,0,-12,30]").unwrap();
        assert_eq!(
            (pen.input_ver, pen.pressure_x1000, pen.tilt_x),
            (2, 725, -12)
        );
        let text = browser_input(b"[5,0,0,0,0,0,0,0,252,0,0]").unwrap();
        assert_eq!((text.input_ver, text.keycode), (1, 252));
        assert!(browser_input(b"[0,0,0,65536,0,0,0,0,0,0,0]").is_none());
        assert!(browser_input(b"[8,0,0,0,0,0,0,0,0,0,0]").is_none());
        assert!(browser_input(b"[]").is_none());
    }

    #[test]
    fn only_the_registered_peer_receives_owned_frames() {
        let route = VideoRoute::default();
        let peer = PeerId::udp("127.0.0.1:23456".parse().unwrap());
        let mut viewer = route.subscribe(peer);
        assert!(route.sender(PeerId::usb(1)).is_none());
        let nal = frame(vec![0, 0, 0, 1, 0x65]);
        let original = nal.data.as_ptr();
        route
            .sender(peer)
            .unwrap()
            .try_send(VideoFrame {
                session_id: 7,
                stream_epoch: 1,
                nal,
            })
            .unwrap();
        assert_eq!(
            viewer.frames.try_recv().unwrap().nal.data.as_ptr(),
            original
        );
        drop(viewer);
        assert!(route.sender(peer).is_none());
    }

    #[test]
    fn rtp_tracks_idle_then_motion_without_a_frame_of_lag() -> Result<(), Error> {
        let mut video = VideoRtp::new();
        let start = std::time::Instant::now();
        let mut timestamp = |micros| -> Result<u32, Error> {
            let mut nal = frame(vec![0, 0, 0, 1, 0x65, 1]);
            nal.timestamp = start + Duration::from_micros(micros);
            Ok(video.packets(nal)?[0].header.timestamp)
        };
        let first = timestamp(0)?;
        let resumed = timestamp(750_000)?;
        assert_eq!(resumed.wrapping_sub(first), 67_500);
        assert_eq!(timestamp(766_667)?.wrapping_sub(resumed), 1_500);
        Ok(())
    }

    #[test]
    fn paired_transport_routes_an_intact_access_unit() -> Result<(), Error> {
        let _slot = crate::diagnostics::tests::FALLBACK_SLOT.lock();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(check_direct_transport())
    }

    async fn check_direct_transport() -> Result<(), Error> {
        use std::sync::atomic::Ordering;
        let socket = std::net::UdpSocket::bind("0.0.0.0:0")?;
        let host = SocketAddr::from((Ipv4Addr::LOCALHOST, socket.local_addr()?.port()));
        socket.set_nonblocking(true)?;
        let shared = SharedControl::new(host.port(), 15_000_000);
        shared.pairing.lock().configure(true, [1; 16]);
        *shared.stream_socket.lock() = Some(socket);
        shared.running.store(true, Ordering::SeqCst);
        let code = shared.pairing.lock().code();
        let (video_tx, video_rx) = mpsc::channel(4);
        let (_audio_tx, audio_rx) = mpsc::channel(4);
        let (supervisor, _commands) = std::sync::mpsc::channel();
        let transport = crate::transport::start_sender(
            video_rx,
            audio_rx,
            host.port(),
            shared.clone(),
            supervisor,
            1,
        );
        let client = async {
            let login = Login {
                code: format!("{code:06}"),
                remember: true,
                ..Default::default()
            };
            let mut client =
                ControlClient::connect(host, shared.clone(), &login, 1024, 768, false, false)
                    .await?;
            assert!(client.credential.is_some());
            let nal = frame(vec![42; 8192]);
            let address = nal.data.as_ptr() as usize;
            video_tx.send(nal).await?;
            let received = time::timeout(
                Duration::from_secs(3),
                client.viewer.as_mut().unwrap().frames.recv(),
            )
            .await?
            .ok_or("Direct video channel closed")?;
            assert_eq!(received.session_id, client.session);
            assert_eq!(received.nal.data.as_ptr() as usize, address);
            assert_eq!(received.nal.data.len(), 8192);
            shared.running.store(false, Ordering::SeqCst);
            Ok::<_, Error>(())
        };
        time::timeout(Duration::from_secs(10), async {
            tokio::try_join!(transport, client)
        })
        .await??;
        Ok(())
    }

    #[tokio::test]
    async fn negotiates_h264_and_transmits_rtp() -> Result<(), Error> {
        check_playout(false).await?;
        check_playout(true).await
    }

    async fn check_playout(enabled: bool) -> Result<(), Error> {
        use webrtc::rtp_transceiver::{
            rtp_codec::RTPCodecType, rtp_transceiver_direction::RTCRtpTransceiverDirection,
            RTCRtpTransceiverInit,
        };
        let mut media = MediaEngine::default();
        media.register_default_codecs()?;
        if enabled {
            register_playout(&mut media)?;
        }
        let registry = register_default_interceptors(Registry::new(), &mut media)?;
        let api = APIBuilder::new()
            .with_media_engine(media)
            .with_interceptor_registry(registry)
            .build();
        let receiver = api.new_peer_connection(RTCConfiguration::default()).await?;
        let channel = if enabled {
            Some(receiver.create_data_channel("input", None).await?)
        } else {
            None
        };
        receiver
            .add_transceiver_from_kind(
                RTPCodecType::Video,
                Some(RTCRtpTransceiverInit {
                    direction: RTCRtpTransceiverDirection::Recvonly,
                    send_encodings: Vec::new(),
                }),
            )
            .await?;
        let pairing = receiver.create_data_channel("pair", None).await?;
        if enabled {
            receiver
                .add_transceiver_from_kind(
                    RTPCodecType::Audio,
                    Some(RTCRtpTransceiverInit {
                        direction: RTCRtpTransceiverDirection::Recvonly,
                        send_encodings: Vec::new(),
                    }),
                )
                .await?;
        }
        let (sound_tx, mut sound_rx) = mpsc::channel(1);
        let (packet_tx, mut packet_rx) = mpsc::channel(1);
        receiver.on_track(Box::new(move |track, _, _| {
            let tx = if track.kind() == RTPCodecType::Audio {
                sound_tx.clone()
            } else {
                packet_tx.clone()
            };
            Box::pin(async move {
                if let Ok((packet, _)) = track.read_rtp().await {
                    let _ = tx.send(packet).await;
                }
            })
        }));
        let offer = receiver.create_offer(None).await?;
        let mut gathered = receiver.gathering_complete_promise().await;
        receiver.set_local_description(offer).await?;
        time::timeout(Duration::from_secs(8), gathered.recv()).await?;
        let offer = receiver
            .local_description()
            .await
            .ok_or("No receiver offer")?;
        let (sender, track, _, audio, answer) = negotiate(offer.sdp, enabled).await?;
        let (mut logins, mut events) = listen_channels(&sender, enabled);
        let playout_id = answer
            .sdp
            .lines()
            .find(|line| line.starts_with("a=extmap:") && line.contains(PLAYOUT.uri().as_ref()))
            .and_then(|line| line[9..].split([' ', '/']).next()?.parse::<u8>().ok());
        assert_eq!(playout_id.is_some(), enabled);
        receiver.set_remote_description(answer).await?;
        let result = time::timeout(Duration::from_secs(12), async {
            while sender.connection_state() != RTCPeerConnectionState::Connected {
                time::sleep(Duration::from_millis(50)).await;
            }
            while pairing.ready_state()
                != webrtc::data_channel::data_channel_state::RTCDataChannelState::Open
            {
                time::sleep(Duration::from_millis(10)).await;
            }
            pairing
                .send_text(r#"{"code":"012345","remember":true}"#)
                .await?;
            let (_, login) = logins.recv().await.ok_or("Missing login")?;
            assert_eq!(login.code, "012345");
            assert!(login.remember);
            assert_eq!(audio.is_some(), enabled);
            if let Some(sound) = audio {
                let wire = AudioHeader {
                    session_id: 7,
                    stream_epoch: 1,
                    audio_seq: 42,
                    capture_ts_us: 0,
                    discontinuity: false,
                }
                .encode(&[0xf8, 0xff, 0xfe])?;
                assert!(audio_sample(&wire, 8).is_none());
                let sample = audio_sample(&wire, 7).unwrap();
                loop {
                    sound.write_sample(&sample).await?;
                    if let Ok(Some(packet)) =
                        time::timeout(Duration::from_millis(50), sound_rx.recv()).await
                    {
                        assert_eq!(packet.payload, sample.data);
                        break;
                    }
                }
            }
            if let Some(channel) = channel {
                use webrtc::data_channel::data_channel_state::RTCDataChannelState;
                while channel.ready_state() != RTCDataChannelState::Open {
                    time::sleep(Duration::from_millis(10)).await;
                }
                channel.send_text("[1,0,1,123,456,700,0,0,0,5,-12]").await?;
                let event = events.recv().await.flatten().ok_or("Input closed")?;
                assert_eq!(
                    (event.x_norm, event.y_norm, event.pressure_x1000),
                    (123, 456, 700)
                );
            } else {
                assert!(events.recv().await.is_none());
            }
            let fixture =
                include_bytes!("../../ios/EternalMonitorTests/Fixtures/single_idr_64x64.h264");
            let mut video = VideoRtp::new();
            loop {
                video.send(&track, frame(fixture.to_vec())).await?;
                if let Ok(Some(packet)) =
                    time::timeout(Duration::from_millis(100), packet_rx.recv()).await
                {
                    assert!(!packet.payload.is_empty());
                    if let Some(id) = playout_id {
                        assert_eq!(
                            packet.header.get_extension(id).as_deref(),
                            Some(&[0, 0, 0][..])
                        );
                    }
                    return Ok::<(), Error>(());
                }
            }
        })
        .await;
        sender.close().await?;
        receiver.close().await?;
        result??;
        Ok(())
    }
}
