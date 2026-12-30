//! The browser viewer end to end: the real supervisor, synthetic capture,
//! encoder, transport, web server and WebRTC, with a WebRTC peer that does
//! what the page does. It offers over HTTP, logs in on the session channel,
//! decodes the H.264 it receives and says a word every second.
#![cfg(feature = "browser-viewer")]

use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use eternal_host::browser::BrowserViewer;
use eternal_host::capture::synthetic::decode_frame_counter_from_luma;
use eternal_host::control::{SharedControl, SupervisorCommand};
use eternal_host::gpu::GpuInfo;
use eternal_host::input::InputThread;
use eternal_host::pipeline::DEFAULT_BITRATE_BPS;
use eternal_wire::v2::control::{
    encode_control, parse_control, ByeReason, ControlMessage, Hello2, HelloAck, HelloStatus, Ping,
    ReceiverReport, CAP_DECODE_H264, CAP_DECODE_HEVC, CODEC_H264, CODEC_HEVC,
};
use serde_json::{json, Value};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::channel::ChannelId;
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::rtp::Extension;
use str0m::{Candidate, Event, Input, Output, Rtc, RtcConfig};

#[path = "support/free_port.rs"]
mod free_port;
use free_port::on_a_free_port;

const SIZE: (u32, u32) = (640, 360);
/// Backstops, not expectations: a loaded machine starts an encoder slowly.
const SOON: Duration = Duration::from_secs(20);
const TIMED_OUT: Duration = Duration::from_secs(60);

/// One host at a time: they share the process's statistics and environment.
static ONE_HOST: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Everything the host logged.
static LOG: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());

struct LogWriter;

impl Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        LOG.lock().unwrap().extend_from_slice(bytes);
        if std::env::var_os("BROWSER_TEST_LOG").is_some() {
            let _ = std::io::stderr().write_all(bytes);
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn log_from(start: usize) -> String {
    String::from_utf8_lossy(&LOG.lock().unwrap()[start..]).into_owned()
}

/// The host, pairing turned on, with its page on a free port.
struct Host {
    shared: SharedControl,
    supervisor_tx: mpsc::Sender<SupervisorCommand>,
    supervisor: Option<std::thread::JoinHandle<()>>,
    viewer: Option<BrowserViewer>,
    page: SocketAddr,
    port: u16,
    log_start: usize,
    _one: std::sync::MutexGuard<'static, ()>,
}

impl Host {
    fn start() -> Self {
        Self::start_with(|_| {})
    }

    fn start_with(configure: impl FnOnce(&mut SharedControl)) -> Self {
        let one = ONE_HOST.lock().unwrap_or_else(|error| error.into_inner());
        let _ = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .with_writer(|| LogWriter)
            .try_init();
        ffmpeg_next::init().unwrap();
        std::env::set_var("ETERNAL_USB_DIRECT", "127.0.0.1:0");
        std::env::set_var("ETERNAL_CAPTURE", "synthetic");
        std::env::set_var("ETERNAL_AUDIO", "synthetic");
        std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{}x{}", SIZE.0, SIZE.1));
        let (port, mut shared) = on_a_free_port(DEFAULT_BITRATE_BPS);
        *shared.encoder_override.lock() = Some("libx264".into());
        configure(&mut shared);
        let log_start = LOG.lock().unwrap().len();
        let (supervisor_tx, supervisor_rx) = mpsc::channel();
        let (run_shared, run_tx) = (shared.clone(), supervisor_tx.clone());
        let supervisor = std::thread::spawn(move || {
            eternal_host::supervisor::run(
                port,
                run_shared,
                GpuInfo::software_fallback(),
                run_tx,
                supervisor_rx,
            );
        });
        let viewer = BrowserViewer::start(0, shared.clone()).unwrap();
        let page = SocketAddr::from((Ipv4Addr::LOCALHOST, viewer.address().port()));
        Self {
            shared,
            supervisor_tx,
            supervisor: Some(supervisor),
            viewer: Some(viewer),
            page,
            port,
            log_start,
            _one: one,
        }
    }

    fn command(&self, command: SupervisorCommand) {
        self.supervisor_tx.send(command).unwrap();
    }

    fn code(&self) -> String {
        format!("{:06}", self.shared.pairing.lock().code())
    }

    /// A browser that pairs with the PC's code and wants what `wants` says.
    fn paired(&self, wants: Value) -> Browser {
        let mut login = json!({ "code": self.code(), "width": 1280, "height": 800 });
        login
            .as_object_mut()
            .unwrap()
            .extend(wants.as_object().unwrap().clone());
        self.login(login)
    }

    fn login(&self, login: Value) -> Browser {
        let mut browser = Browser::connect(self.page);
        browser.login = Some(login);
        browser
    }

    /// A browser that comes back with what it kept from an earlier login.
    fn returning(&self, kept: &Value) -> Browser {
        let mut browser = Browser::connect_with(self.page, &kept["pass"], plays_all());
        browser.login = Some(json!({
            "saved": kept["credential"], "remember": true, "width": 1280, "height": 800,
        }));
        browser
    }

    fn log(&self) -> String {
        log_from(self.log_start)
    }

    fn wait_for_log(&self, line: &str) -> String {
        let deadline = Instant::now() + SOON;
        loop {
            let log = self.log();
            if log.contains(line) {
                return log;
            }
            assert!(Instant::now() < deadline, "{line:?} never logged:\n{log}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // As the app quits: the stream first, then its viewer.
        self.shared.stop();
        let _ = self.supervisor_tx.send(SupervisorCommand::Shutdown);
        if let Some(supervisor) = self.supervisor.take() {
            let _ = supervisor.join();
        }
        if let Some(viewer) = self.viewer.take() {
            viewer.stop(Duration::from_secs(5));
        }
    }
}

struct Picture {
    counter: u64,
    size: (u32, u32),
    time: MediaTime,
}

/// What the page is to the PC.
struct Browser {
    rtc: Rtc,
    socket: UdpSocket,
    session: ChannelId,
    input: ChannelId,
    /// Sent once connected. None waits, as before the page's login.
    login: Option<Value>,
    connected: bool,
    said: Vec<Value>,
    pictures: Vec<Picture>,
    /// RTP times of the audio packets.
    audio: Vec<u64>,
    playout_delay: Option<(MediaTime, MediaTime)>,
    decoder: ffmpeg_next::codec::decoder::Video,
    broken: bool,
    last_asked: Instant,
    keyframes: u32,
    /// Loses one in this many video packets on the way in.
    lose_one_in: Option<u32>,
    /// Loses the next RTP packet, whatever it is.
    lose_next: bool,
    video_packets: u32,
    /// What arrived, by payload type, and which are the video's: first sent
    /// and sent again.
    streams: HashMap<u8, Stream>,
    video_types: Option<(u8, u8)>,
    started: Instant,
    last_word: Instant,
    /// What it says about the PC's sound in every word.
    plays_sound: bool,
    closed: bool,
}

/// RTP packets of one payload type, as a browser's statistics count them.
#[derive(Default)]
struct Stream {
    received: u64,
    first: u64,
    highest: u64,
}

impl Stream {
    fn count(&mut self, seq: u16) {
        if self.received == 0 {
            // Room for one from before the first.
            self.first = u64::from(seq) + 0x1_0000;
            self.highest = self.first;
        }
        self.received += 1;
        let ahead = seq.wrapping_sub(self.highest as u16);
        if ahead < 0x8000 {
            self.highest += u64::from(ahead);
        }
    }

    fn lost(&self) -> u64 {
        (self.highest + 1 - self.first).saturating_sub(self.received)
    }
}

fn plays_all() -> RtcConfig {
    Rtc::builder()
        .clear_codecs()
        .enable_h264(true)
        .enable_opus(true, false)
        .set_extension(5, Extension::PlayoutDelay)
}

/// An offer as the page makes it, from the peer that made it.
fn offer(
    socket: &UdpSocket,
    config: RtcConfig,
) -> (Rtc, SdpOffer, SdpPendingOffer, [ChannelId; 2]) {
    let mut rtc = config.build(Instant::now());
    let local = socket.local_addr().unwrap();
    rtc.add_local_candidate(Candidate::host(local, "udp").unwrap());
    let mut change = rtc.sdp_api();
    let channels = ["session", "input"].map(|label| change.add_channel(label.into()));
    change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
    let (offer, pending) = change.apply().unwrap();
    (rtc, offer, pending, channels)
}

impl Browser {
    fn connect(page: SocketAddr) -> Self {
        Self::connect_with(page, &json!(""), plays_all())
    }

    fn connect_with(page: SocketAddr, pass: &Value, config: RtcConfig) -> Self {
        Self::from_address(page, pass, config, Ipv4Addr::LOCALHOST)
    }

    fn from_address(page: SocketAddr, pass: &Value, config: RtcConfig, ip: Ipv4Addr) -> Self {
        Self::negotiate(ip, config, |offer| {
            let body = json!({"sdp":offer.to_sdp_string(),"pass":pass}).to_string();
            let request = format!("POST /offer HTTP/1.1\r\nHost: {page}\r\nOrigin: http://{page}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len());
            let (status, _, answer) = http_from(ip, page, &request);
            assert_eq!(status, 200, "{answer}");
            serde_json::from_str(&answer).unwrap()
        })
    }

    fn negotiate(
        ip: Ipv4Addr,
        config: RtcConfig,
        answer: impl FnOnce(SdpOffer) -> SdpAnswer,
    ) -> Self {
        let socket = UdpSocket::bind((ip, 0)).unwrap();
        let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(4 * 1024 * 1024);
        // Not a read timeout: on Windows a read that times out can lose the
        // packet that arrives at that moment.
        socket.set_nonblocking(true).unwrap();
        let (mut rtc, offer, pending, [session, input]) = offer(&socket, config);
        let answer = answer(offer);
        rtc.sdp_api().accept_answer(pending, answer).unwrap();
        let codec = ffmpeg_next::decoder::find(ffmpeg_next::codec::Id::H264).unwrap();
        let decoder = ffmpeg_next::codec::Context::new_with_codec(codec)
            .decoder()
            .video()
            .unwrap();
        let now = Instant::now();
        Self {
            rtc,
            socket,
            session,
            input,
            login: None,
            connected: false,
            said: Vec::new(),
            pictures: Vec::new(),
            audio: Vec::new(),
            playout_delay: None,
            decoder,
            broken: true,
            last_asked: now,
            keyframes: 0,
            lose_one_in: None,
            lose_next: false,
            video_packets: 0,
            streams: HashMap::new(),
            video_types: None,
            started: now,
            last_word: now,
            plays_sound: false,
            closed: false,
        }
    }

    /// Runs until `done`, which must come within the backstop.
    fn until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + TIMED_OUT;
        while !done(self) {
            assert!(
                Instant::now() < deadline,
                "never {what}: connected={} closed={} pictures={} said={:?}\n{}",
                self.connected,
                self.closed,
                self.pictures.len(),
                self.said,
                log_from(0),
            );
            self.step();
        }
    }

    fn run_for(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.step();
        }
    }

    fn pictures(&mut self, more: usize) {
        let want = self.pictures.len() + more;
        self.until("showed the pictures", |browser| {
            browser.pictures.len() >= want
        });
    }

    fn ready(&mut self) -> Value {
        self.until("let in", |browser| !browser.said.is_empty());
        assert_eq!(self.said[0]["ready"], true, "{:?}", self.said);
        self.said[0].clone()
    }

    /// The code the PC turns this browser away with.
    fn refused(&mut self) -> String {
        self.until("turned away", |browser| !browser.said.is_empty());
        self.said[0]["error"]
            .as_str()
            .unwrap_or_else(|| panic!("{:?}", self.said))
            .into()
    }

    /// The code the PC ends this view with.
    fn ended(&mut self) -> String {
        let ended = |browser: &Self| {
            browser
                .said
                .iter()
                .find_map(|said| said["ended"].as_str().map(String::from))
        };
        self.until("told why it ended", |browser| ended(browser).is_some());
        ended(self).unwrap()
    }

    fn send_input(&mut self, event: Value) {
        let mut channel = self.rtc.channel(self.input).expect("input channel");
        assert!(channel.write(false, event.to_string().as_bytes()).unwrap());
        self.drain();
    }

    /// As the page does when it goes away.
    fn leave(mut self) {
        self.rtc.close().unwrap();
        self.drain();
    }

    /// One turn: what the peer has to say, then one packet or a short wait.
    fn step(&mut self) {
        self.drain();
        let mut bytes = [0; 2000];
        let received = self.socket.recv_from(&mut bytes);
        if received.is_err() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let now = Instant::now();
        let input = match &received {
            Ok((len, source)) => {
                if self.loses(&bytes[..*len]) {
                    return;
                }
                self.count(&bytes[..*len]);
                let Ok(contents) = bytes[..*len].try_into() else {
                    return;
                };
                Input::Receive(
                    now,
                    Receive {
                        proto: Protocol::Udp,
                        source: *source,
                        destination: self.socket.local_addr().unwrap(),
                        contents,
                    },
                )
            }
            Err(_) => Input::Timeout(now),
        };
        self.rtc.handle_input(input).unwrap();
        self.drain();
        let login = self.login.take().filter(|login| {
            let sent = self.connected && self.say(login);
            !sent
        });
        self.login = login;
        let ready = self.said.first().is_some_and(|said| said["ready"] == true);
        if ready && now.duration_since(self.last_word) >= Duration::from_millis(500) {
            self.last_word = now;
            let time = now.duration_since(self.started).as_millis() as u64;
            self.say(&json!({ "time": time, "video": self.counts(), "sound": self.plays_sound }));
        }
    }

    /// As browsers count: packets sent again are received and repaired, and
    /// what they bring was still lost.
    fn counts(&self) -> Option<Value> {
        let (video, again) = self.video_types?;
        let video = self.streams.get(&video)?;
        let repaired = self.streams.get(&again).map_or(0, |again| again.received);
        Some(json!({
            "received": video.received + repaired,
            "lost": video.lost(),
            "repaired": repaired,
            "decoded": self.pictures.len(),
        }))
    }

    fn count(&mut self, packet: &[u8]) {
        let rtp = packet.len() > 4 && packet[0] >> 6 == 2 && !(192..224).contains(&packet[1]);
        if rtp {
            let seq = u16::from_be_bytes([packet[2], packet[3]]);
            self.streams.entry(packet[1] & 0x7f).or_default().count(seq);
        }
    }

    fn say(&mut self, message: &Value) -> bool {
        let Some(mut channel) = self.rtc.channel(self.session) else {
            return false;
        };
        let sent = channel.write(false, message.to_string().as_bytes());
        self.drain();
        sent.unwrap_or(false)
    }

    /// Whether the network loses this packet: some of the video the first time
    /// it is sent. Repairs get through: this peer forgets a gap within 100
    /// packets, before it would ask again. scripts/browser_viewer_check.js
    /// loses those too.
    fn loses(&mut self, packet: &[u8]) -> bool {
        let rtp = packet.len() > 1 && packet[0] >> 6 == 2 && !(192..224).contains(&packet[1]);
        if rtp && std::mem::take(&mut self.lose_next) {
            return true;
        }
        let video = rtp
            && self
                .video_types
                .is_some_and(|(pt, _)| packet[1] & 0x7f == pt);
        let Some(one_in) = self.lose_one_in.filter(|_| video) else {
            return false;
        };
        self.video_packets += 1;
        self.video_packets.is_multiple_of(one_in)
    }

    fn drain(&mut self) {
        loop {
            // An error when the PC closes before the channels are up.
            let Ok(output) = self.rtc.poll_output() else {
                self.closed = true;
                self.rtc.disconnect();
                return;
            };
            match output {
                Output::Timeout(_) => return,
                Output::Transmit(datagram) => {
                    let _ = self
                        .socket
                        .send_to(&datagram.contents, datagram.destination);
                }
                Output::Event(event) => self.note(event),
            }
        }
    }

    fn note(&mut self, event: Event) {
        match event {
            Event::Connected => self.connected = true,
            Event::ChannelData(message) if message.id == self.session => {
                self.said
                    .push(serde_json::from_slice(&message.data).unwrap());
            }
            Event::Closed => self.closed = true,
            Event::MediaData(media) if media.params.spec().codec.is_audio() => {
                self.audio.push(media.time.numer());
            }
            Event::MediaData(media) => {
                let again = media.params.resend().map_or(0, |again| *again);
                self.video_types = Some((*media.pt, again));
                self.playout_delay = media
                    .ext_vals
                    .play_delay_min
                    .zip(media.ext_vals.play_delay_max);
                // A whole one starts with its parameter sets. Without its
                // first packet it still counts as contiguous when it is the
                // first picture, and no decoder can start from it.
                let keyframe = [7, 5]
                    .iter()
                    .all(|&kind| eternal_wire::h264::contains_nal_type(&media.data, kind));
                self.keyframes += u32::from(keyframe);
                if !media.contiguous && !keyframe {
                    self.broken = true;
                }
                if keyframe {
                    self.broken = false;
                }
                if self.broken {
                    self.ask_for_keyframe(media.mid);
                    return;
                }
                let packet = ffmpeg_next::Packet::copy(&media.data);
                self.decoder.send_packet(&packet).expect("decodable H.264");
                let mut frame = ffmpeg_next::frame::Video::empty();
                while self.decoder.receive_frame(&mut frame).is_ok() {
                    self.pictures.push(Picture {
                        counter: decode_frame_counter_from_luma(
                            frame.data(0),
                            frame.stride(0),
                            frame.width(),
                        ),
                        size: (frame.width(), frame.height()),
                        time: media.time,
                    });
                }
            }
            _ => {}
        }
    }

    /// As browsers do: again and again until one comes.
    fn ask_for_keyframe(&mut self, mid: Mid) {
        if self.last_asked.elapsed() >= Duration::from_millis(100) {
            self.last_asked = Instant::now();
            if let Some(mut writer) = self.rtc.writer(mid) {
                let _ = writer.request_keyframe(None, KeyframeRequestKind::Pli);
            }
        }
    }
}

/// One request, and its whole answer: status, headers and body.
fn http(page: SocketAddr, request: &str) -> (u16, String, String) {
    http_from(Ipv4Addr::LOCALHOST, page, request)
}

fn http_from(ip: Ipv4Addr, page: SocketAddr, request: &str) -> (u16, String, String) {
    let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
    socket.bind(&SocketAddr::from((ip, 0)).into()).unwrap();
    socket.connect(&page.into()).unwrap();
    let mut stream: TcpStream = socket.into();
    stream.set_read_timeout(Some(SOON)).unwrap();
    // The server may answer, and hang up, before it has read it all.
    let _ = stream.write_all(request.as_bytes());
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok());
    (
        status.unwrap_or_else(|| panic!("no status: {answer:?}")),
        head.to_lowercase(),
        body.into(),
    )
}

fn post(page: SocketAddr, headers: &str, body: &str) -> (u16, String, String) {
    http(
        page,
        &format!(
            "POST /offer HTTP/1.1\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
}

fn post_offer(page: SocketAddr, sdp: &str, pass: &Value) -> (u16, String, String) {
    let headers =
        format!("Host: {page}\r\nOrigin: http://{page}\r\nContent-Type: application/json\r\n");
    post(
        page,
        &headers,
        &json!({ "sdp": sdp, "pass": pass }).to_string(),
    )
}

/// An iPad on Wi-Fi: it connects, answers, and says what it was sent.
struct Ipad {
    socket: UdpSocket,
    host: SocketAddr,
    session_id: u32,
    sequence: u32,
    codec: Option<u8>,
    last_report: Instant,
}

impl Ipad {
    /// The PC's answer to one HELLO2.
    fn hello(host: &Host, nonce: u32, decoder_caps: u16) -> (UdpSocket, SocketAddr, HelloAck) {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, host.port));
        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: nonce,
            listen_port: 0,
            decoder_caps,
            feature_caps: 0,
            screen_px_w: 640,
            screen_px_h: 360,
            screen_pt_w: 640,
            screen_pt_h: 360,
            refresh_hz: 60,
            device_name: "Test iPad".into(),
            device_id: 17,
            preferred_fps: 0,
            auth_token: host.shared.pairing.lock().token(),
            pairing_code: 0,
        });
        let deadline = Instant::now() + TIMED_OUT;
        let mut bytes = [0; 2048];
        loop {
            assert!(Instant::now() < deadline, "the iPad got no answer");
            socket
                .send_to(&encode_control(0, 1, &hello), address)
                .unwrap();
            if let Ok((len, _)) = socket.recv_from(&mut bytes) {
                if let Ok((_, ControlMessage::HelloAck(ack))) = parse_control(&bytes[..len]) {
                    return (socket, address, ack);
                }
            }
        }
    }

    fn connect(host: &Host, nonce: u32, decoder_caps: u16) -> Self {
        let (socket, address, ack) = Self::hello(host, nonce, decoder_caps);
        assert_eq!(ack.status, HelloStatus::Ok);
        let mut ipad = Self {
            socket,
            host: address,
            session_id: ack.session_id,
            sequence: 1,
            codec: None,
            last_report: Instant::now(),
        };
        ipad.send(ControlMessage::Ping(Ping { t1_us: 1 }));
        ipad
    }

    fn send(&mut self, message: ControlMessage) {
        self.sequence += 1;
        let bytes = encode_control(self.session_id, self.sequence, &message);
        self.socket.send_to(&bytes, self.host).unwrap();
    }

    /// Streams until the PC says it sends `codec`.
    fn until_codec(&mut self, codec: u8) {
        let deadline = Instant::now() + TIMED_OUT;
        let mut bytes = [0; 2048];
        while self.codec != Some(codec) {
            assert!(
                Instant::now() < deadline,
                "the iPad's codec stayed {:?}",
                self.codec
            );
            if self.last_report.elapsed() >= Duration::from_millis(400) {
                self.last_report = Instant::now();
                self.send(ControlMessage::ReceiverReport(ReceiverReport {
                    frames_complete: 1,
                    ..Default::default()
                }));
            }
            let Ok((len, _)) = self.socket.recv_from(&mut bytes) else {
                continue;
            };
            if let Ok((_, ControlMessage::Heartbeat(heartbeat))) = parse_control(&bytes[..len]) {
                self.codec = Some(heartbeat.stream_config.codec);
            }
        }
    }
}

#[test]
fn a_browser_pairs_watches_comes_back_and_loses_access_with_the_pairing() {
    let host = Host::start();
    let first_code = host.code();
    let mut browser = host.paired(json!({ "remember": true }));
    let ready = browser.ready();
    let kept = ready["saved"].clone();
    let token = eternal_host::pairing::token_hex(&host.shared.pairing.lock().token());
    assert!(!kept.to_string().contains(&token));
    browser.pictures(60);
    let shown: Vec<_> = browser
        .pictures
        .iter()
        .map(|picture| picture.counter)
        .collect();
    assert!(
        shown.windows(2).all(|pair| pair[0] < pair[1]),
        "pictures go forward: {shown:?}"
    );
    assert_eq!(browser.pictures[0].size, SIZE);
    assert!(browser
        .pictures
        .windows(2)
        .all(|pair| pair[0].time < pair[1].time));
    assert_eq!(
        browser.playout_delay,
        Some((MediaTime::ZERO, MediaTime::ZERO)),
        "shown at once"
    );
    // The page's words reach the session as an iPad's reports do.
    browser.until("reported", |_| {
        let report = host.shared.session.lock().last_report();
        report.is_some_and(|report| report.frames_complete > 0 && report.frags_received > 0)
    });
    let address = browser.socket.local_addr().unwrap().to_string();
    browser.leave();
    let log = host.wait_for_log("transport=browser");
    assert!(log.contains("end=goodbye"), "{log}");
    assert!(log.contains("device=Browser"), "{log}");
    assert!(
        !log.contains(&address),
        "the browser's address is logged:\n{log}"
    );
    assert!(!host.shared.client_connected());

    // A code pairs once. The saved credential needs none.
    assert_ne!(host.code(), first_code);
    let mut again = host.login(json!({ "code": first_code, "width": 1280, "height": 800 }));
    assert_eq!(again.refused(), "wrong_code");
    let mut browser = host.returning(&kept);
    assert_eq!(browser.ready()["saved"], kept);
    browser.pictures(10);

    // The same browser again, in another tab or reloaded, takes over.
    let mut reloaded = host.returning(&kept);
    reloaded.ready();
    assert_eq!(browser.ended(), "replaced");
    reloaded.pictures(10);

    host.shared.pairing.lock().regenerate_token().unwrap();
    assert_eq!(reloaded.ended(), "pairing_changed");
    let mut expired = host.returning(&kept);
    assert_eq!(expired.refused(), "saved_expired");
    expired.until("closed", |browser| browser.closed);
    let mut fresh = host.paired(json!({}));
    assert_eq!(
        fresh.ready()["saved"],
        Value::Null,
        "it asked for nothing to keep"
    );
    fresh.pictures(10);
}

/// What reaches the thread that hands input to Windows, on every platform.
/// `e2e_synthetic` follows it from there.
#[test]
fn a_paired_browser_controls_the_pc_and_hears_it() {
    use eternal_host::input::{
        KIND_MOUSE_ABS, KIND_TEXT, PHASE_BEGAN, PHASE_CANCELLED, PHASE_ENDED,
    };
    let (input, given) = InputThread::recording();
    let host = Host::start_with(|shared| shared.input = Arc::new(input));
    let mut viewer = host.paired(json!({ "input": true, "audio": true }));
    viewer.ready();
    viewer.pictures(10);
    // A click in the middle, some text, and events the PC does not take.
    for event in [
        json!([2, 0, 1, 32768, 32768, 0, 0, 0, 0, 0, 0, 100]),
        json!([2, 0, 9, 32768, 32768, 0, 0, 0, 0, 0, 0, 100]),
        json!({ "kind": 2 }),
        json!([2, 2, 1, 32768, 32768, 0, 0, 0, 0, 0, 0, 150]),
        json!([5, 0, 0, 0, 0, 0, 0, 0, 252, 0, 0, 160]),
    ] {
        viewer.send_input(event);
    }
    viewer.until("clicked and typed", |_| given.lock().len() >= 3);
    viewer.run_for(Duration::from_millis(100));
    let took: Vec<_> = std::mem::take(&mut *given.lock())
        .iter()
        .map(|event| (event.kind, event.phase, event.x_norm, event.keycode))
        .collect();
    assert_eq!(
        took,
        [
            (KIND_MOUSE_ABS, PHASE_BEGAN, 32_768, 0),
            (KIND_MOUSE_ABS, PHASE_ENDED, 32_768, 0),
            (KIND_TEXT, PHASE_BEGAN, 0, 252),
        ]
    );

    viewer.until("heard the PC", |browser| browser.audio.len() >= 50);
    // The PC plays too until the page says that it plays the sound.
    assert!(!host.shared.sound_can_move(false));
    viewer.plays_sound = true;
    viewer.until("said so", |_| host.shared.sound_can_move(false));
    let steps: Vec<_> = viewer
        .audio
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .collect();
    let frame = eternal_host::audio::FRAME_SAMPLES as u64;
    let whole = steps.iter().filter(|step| **step == frame).count();
    assert!(whole * 10 >= steps.len() * 9, "{steps:?}");

    // The host forwards a final button release before the browser closes.
    viewer.send_input(json!([2, 0, 1, 100, 100, 0, 0, 0, 0, 0, 0, 5000]));
    viewer.send_input(json!([2, 3, 1, 100, 100, 0, 0, 0, 0, 0, 0, 5010]));
    viewer.leave();
    host.wait_for_log("transport=browser");
    let last = given.lock().last().map(|event| event.phase);
    assert_eq!(last, Some(PHASE_CANCELLED));
    given.lock().clear();

    // One that only watches controls nothing.
    let mut watching = host.paired(json!({}));
    watching.ready();
    watching.pictures(5);
    watching.send_input(json!([2, 0, 1, 32768, 32768, 0, 0, 0, 0, 0, 0, 100]));
    watching.run_for(Duration::from_millis(300));
    assert!(given.lock().is_empty());
    assert!(watching.audio.is_empty());
}

/// Whether to watch or to control. An iPad needs none with it off.
#[test]
fn a_browser_needs_pairing_turned_on() {
    let host = Host::start();
    let kept = {
        let mut browser = host.paired(json!({ "remember": true }));
        let kept = browser.ready()["saved"].clone();
        browser.pictures(5);
        // Turned off while it watches.
        host.shared.pairing.lock().required = false;
        assert_eq!(browser.ended(), "pairing_changed");
        kept
    };
    host.wait_for_log("transport=browser");
    assert_eq!(host.returning(&kept).refused(), "pairing_off");
    assert_eq!(host.paired(json!({})).refused(), "pairing_off");
    let none = json!({ "width": 1280, "height": 800 });
    assert_eq!(host.login(none).refused(), "pairing_off");
    assert!(!host.shared.client_connected());
    let (_, _, ack) = Ipad::hello(&host, 0x0FF0_0001, CAP_DECODE_H264);
    assert_eq!(ack.status, HelloStatus::Ok);
}

/// A returning browser can watch while others connect.
#[test]
fn only_a_paired_browser_has_the_viewer() {
    let host = Host::start();
    let kept = {
        let mut browser = host.paired(json!({ "remember": true }));
        let kept = browser.ready()["saved"].clone();
        browser.pictures(3);
        browser.leave();
        kept
    };
    host.wait_for_log("transport=browser");

    let step = |browsers: &mut Vec<Browser>| browsers.iter_mut().for_each(Browser::step);
    // One turned away before it connected never hears of it.
    let open = |browsers: &[Browser]| {
        let open = |browser: &&Browser| browser.connected && !browser.closed;
        browsers.iter().filter(open).count()
    };
    let mut waiting: Vec<_> = (0..2).map(|_| Browser::connect(host.page)).collect();
    for browser in &mut waiting {
        browser.until("connected", |browser| browser.connected);
    }
    assert!(!host.shared.client_connected());
    assert_eq!(open(&waiting), 2);

    let mut viewer = host.returning(&kept);
    viewer.ready();
    viewer.pictures(10);
    for browser in &mut waiting {
        browser.login = Some(json!({"code":host.code(), "width":1280, "height":800}));
        assert_eq!(browser.refused(), "busy");
    }
    let mut waiting: Vec<_> = (0..2).map(|_| Browser::connect(host.page)).collect();
    for browser in &mut waiting {
        browser.until("connected", |browser| browser.connected);
    }
    // More keep coming while it watches. Each takes the oldest one's place,
    // and that one is closed.
    let mut came = Vec::new();
    for _ in 0..12 {
        came.push(Instant::now());
        waiting.push(Browser::connect(host.page));
        viewer.pictures(3);
        step(&mut waiting);
    }
    // The newest may take a while to connect on a busy machine. One place too
    // many would keep the third newest open: until it runs out of time to log
    // in, after ten seconds, it still shows.
    let from = Instant::now();
    let third_newest_goes = came[came.len() - 3] + Duration::from_secs(9);
    let settled =
        |waiting: &[Browser]| open(waiting) == 2 && waiting[0].closed && waiting[1].closed;
    while Instant::now() < third_newest_goes
        && (from.elapsed() < Duration::from_secs(1) || !settled(&waiting))
    {
        step(&mut waiting);
        viewer.step();
    }
    assert_eq!(open(&waiting), 2, "two for one address");
    assert!(waiting[0].closed && waiting[1].closed, "the first to come");
    assert_eq!(viewer.said.len(), 1, "{:?}", viewer.said);

    // The last ones never log in, and are let go too.
    let from = Instant::now();
    while open(&waiting) > 0 {
        assert!(from.elapsed() < Duration::from_secs(12), "still open");
        step(&mut waiting);
        viewer.step();
    }
    viewer.pictures(5);
    assert_eq!(host.log().matches("Client session established").count(), 2);
}

/// How many pictures a view gets while others keep the setup thread busy, by
/// hand: `... --test browser_viewer keeps_its_rate -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement: other work on the machine shows in it"]
fn a_view_keeps_its_rate_while_others_try_to_connect() {
    let host = Host::start();
    let mut viewer = host.paired(json!({}));
    viewer.ready();
    viewer.pictures(60);
    let measure = |viewer: &mut Browser| {
        let from = viewer.pictures.len();
        let start = Instant::now();
        viewer.run_for(Duration::from_secs(5));
        (viewer.pictures.len() - from) as f64 / start.elapsed().as_secs_f64()
    };
    let alone = measure(&mut viewer);
    let page = host.page;
    let code = host.code();
    let busy = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (ready, started) = mpsc::channel();
    let others: Vec<_> = (2..=5)
        .map(|last| {
            let (busy, code, ready) = (Arc::clone(&busy), code.clone(), ready.clone());
            std::thread::spawn(move || {
                let mut completed = 0;
                let deadline = Instant::now() + TIMED_OUT;
                while busy.load(Ordering::Relaxed) && Instant::now() < deadline {
                    let mut other = Browser::from_address(
                        page,
                        &json!(""),
                        plays_all(),
                        Ipv4Addr::new(127, 0, 0, last),
                    );
                    other.login = Some(json!({"code":code,"width":1280,"height":800}));
                    assert_eq!(other.refused(), "busy");
                    other.leave();
                    completed += 1;
                    if completed == 1 {
                        ready.send(()).unwrap();
                    }
                }
                completed
            })
        })
        .collect();
    drop(ready);
    let mut count = 0;
    viewer.until("other connections", |_| {
        count += started.try_iter().count();
        count == others.len()
    });
    let crowded = measure(&mut viewer);
    busy.store(false, Ordering::Relaxed);
    let completed: usize = others.into_iter().map(|other| other.join().unwrap()).sum();
    eprintln!(
        "VIEW {alone:.1} fps alone, {crowded:.1} fps with {completed} other completed logins"
    );
    assert!(crowded >= alone * 0.9);
}

/// Connected, but with nothing to play: told so by the check the sender
/// itself uses.
#[test]
fn a_browser_without_the_pcs_video_is_told_so() {
    let host = Host::start();
    let other = Rtc::builder().clear_codecs().enable_vp8(true);
    // H.264 with one unit a packet, which the PC does not send.
    let mut single = Rtc::builder().clear_codecs();
    let types = (108.into(), Some(109.into()));
    single
        .codec_config()
        .add_h264(types.0, types.1, false, 0x42_e01f);
    for config in [other, single] {
        let mut browser = Browser::connect_with(host.page, &json!(""), config);
        browser.login = Some(json!({ "code": host.code(), "width": 1280, "height": 800 }));
        assert_eq!(browser.refused(), "unsupported");
    }
    assert!(!host.shared.client_connected());
}

/// The first device keeps the PC while it is there; the next one gets it
/// once the first has left or gone silent.
#[test]
fn an_ipad_and_a_browser_take_turns() {
    let host = Host::start();
    let mut ipad = Ipad::connect(&host, 0x1BAD_0001, CAP_DECODE_H264);
    ipad.until_codec(CODEC_H264);
    let code = host.code();
    let mut browser = host.paired(json!({}));
    assert_eq!(browser.refused(), "busy");
    assert_eq!(host.code(), code, "a code is not spent on a busy PC");

    ipad.send(ControlMessage::Bye(ByeReason::UserDisconnect));
    host.wait_for_log("transport=wifi");
    let mut browser = host.paired(json!({}));
    browser.ready();
    browser.pictures(10);
    let (_, _, answer) = Ipad::hello(&host, 0x1BAD_0002, CAP_DECODE_H264);
    assert_eq!(answer.status, HelloStatus::Busy);
    // Its session has seen the picture arrive, so a silence is waited out.
    browser.until("reported", |_| {
        let report = host.shared.session.lock().last_report();
        report.is_some_and(|report| report.frames_complete > 0)
    });

    // The tab closes without a goodbye.
    let silent = Instant::now();
    drop(browser);
    let mut nonce = 0x1BAD_0003;
    let ack = loop {
        let (_, _, ack) = Ipad::hello(&host, nonce, CAP_DECODE_H264);
        if ack.status == HelloStatus::Ok {
            break ack;
        }
        assert_eq!(ack.status, HelloStatus::Busy);
        assert!(silent.elapsed() < SOON, "the browser kept the PC");
        nonce += 1;
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_ne!(ack.session_id, 0);
    assert!(
        silent.elapsed() >= Duration::from_secs(2),
        "{:?}",
        silent.elapsed()
    );
}

#[test]
fn the_encoder_follows_the_viewer_between_hevc_and_h264() {
    ffmpeg_next::init().unwrap();
    assert!(
        ffmpeg_next::encoder::find_by_name("libx265").is_some(),
        "this proves nothing with an FFmpeg without libx265"
    );
    let host = Host::start_with(|shared| shared.hevc_enabled.store(true, Ordering::SeqCst));
    let both = CAP_DECODE_H264 | CAP_DECODE_HEVC;
    let mut ipad = Ipad::connect(&host, 0x4E1C_0001, both);
    ipad.until_codec(CODEC_HEVC);
    ipad.send(ControlMessage::Bye(ByeReason::UserDisconnect));
    host.wait_for_log("transport=wifi");

    let mut browser = host.paired(json!({}));
    browser.ready();
    // The decoder takes nothing but H.264, from the first picture on.
    browser.pictures(30);
    assert_eq!(host.shared.active_codec.load(Ordering::SeqCst), CODEC_H264);
    browser.leave();
    host.wait_for_log("transport=browser");

    let mut ipad = Ipad::connect(&host, 0x4E1C_0002, both);
    ipad.until_codec(CODEC_HEVC);
}

#[test]
fn a_view_lasts_through_a_restart_at_another_size_and_ends_with_a_stop() {
    let host = Host::start();
    let mut browser = host.paired(json!({ "remember": true }));
    let kept = browser.ready()["saved"].clone();
    browser.pictures(10);
    let last = browser.pictures.last().unwrap().time;
    let epoch = || {
        let report = host.shared.session.lock().last_report();
        report.map(|report| report.stream_epoch)
    };
    browser.until("reported", |_| epoch().is_some());
    let before = epoch();

    std::env::set_var("ETERNAL_SYNTH_SIZE", "480x272");
    host.command(SupervisorCommand::Restart);
    browser.until("showed the new size", |browser| {
        browser.pictures.last().unwrap().size == (480, 272)
    });
    browser.pictures(10);
    assert_eq!(browser.said.len(), 1, "one login: {:?}", browser.said);
    // The new stream's reports count from its start.
    browser.until("reported on the new stream", |_| epoch() > before);
    let report = host.shared.session.lock().last_report().unwrap();
    assert!(report.highest_seq < 2_000, "{report:?}");
    let resumed = browser
        .pictures
        .iter()
        .find(|picture| picture.size == (480, 272))
        .unwrap();
    assert!(resumed.time > last, "one clock across the restart");

    host.command(SupervisorCommand::Stop);
    assert_eq!(browser.ended(), "stopped");
    let mut stopped = host.returning(&kept);
    assert_eq!(stopped.refused(), "stopped");
    host.command(SupervisorCommand::Start);
    host.wait_for_log("UDP transport ready");
    let deadline = Instant::now() + SOON;
    loop {
        let mut browser = host.returning(&kept);
        browser.until("answered", |browser| !browser.said.is_empty());
        if browser.said[0]["ready"] == true {
            browser.pictures(5);
            break;
        }
        assert!(Instant::now() < deadline, "{:?}", browser.said);
    }
}

/// Graphics tablet has no picture for a browser to show, so the PC goes back
/// to sharing its screen. The code is spent only once the browser is in.
#[test]
fn a_pc_set_as_a_tablet_shares_its_screen_for_a_browser() {
    let host = Host::start();
    let mut browser = host.paired(json!({}));
    browser.ready();
    browser.pictures(5);
    host.shared.tablet_requested.store(true, Ordering::SeqCst);
    host.command(SupervisorCommand::Restart);
    assert_eq!(browser.ended(), "reconnect");
    let code = host.code();
    let deadline = Instant::now() + SOON;
    loop {
        let mut browser = host.paired(json!({}));
        browser.until("answered", |browser| !browser.said.is_empty());
        if browser.said[0]["ready"] == true {
            browser.pictures(5);
            break;
        }
        assert_eq!(browser.said[0]["error"], "restarting");
        assert_eq!(host.code(), code, "a code is not spent on it");
        assert!(Instant::now() < deadline, "never back to a picture");
    }
    assert!(!host.shared.tablet_requested.load(Ordering::SeqCst));
}

#[test]
fn quitting_tells_the_browser() {
    let mut host = Host::start();
    let mut browser = host.paired(json!({}));
    browser.ready();
    browser.pictures(5);
    let (shared, supervisor_tx) = (host.shared.clone(), host.supervisor_tx.clone());
    let supervisor = host.supervisor.take().unwrap();
    let viewer = host.viewer.take().unwrap();
    // As the app's quit path does.
    let quit = std::thread::spawn(move || {
        let started = Instant::now();
        eternal_host::diagnostics::log_session_end_at_quit(&shared);
        let _ = supervisor_tx.send(SupervisorCommand::Shutdown);
        supervisor.join().unwrap();
        viewer.stop(Duration::from_secs(1));
        started.elapsed()
    });
    assert_eq!(browser.ended(), "stopped");
    browser.until("closed", |browser| browser.closed);
    let took = quit.join().unwrap();
    assert!(took < Duration::from_secs(8), "{took:?}");
    assert!(TcpStream::connect(host.page).is_err(), "the port is closed");
}

/// Its first packet holds what the decoder needs to start, and a browser can't
/// know that it is missing: the picture starts with the next keyframe.
#[test]
fn a_browser_that_misses_the_first_packet_gets_another_keyframe() {
    let host = Host::start();
    let mut browser = host.paired(json!({}));
    browser.lose_next = true;
    browser.ready();
    browser.pictures(5);
    assert!(!browser.lose_next);
}

/// Ten in a hundred packets lost: repairs keep the picture going, and the
/// bitrate comes down.
#[test]
fn losses_on_the_way_lower_the_bitrate() {
    let host = Host::start();
    let mut browser = host.paired(json!({}));
    browser.ready();
    browser.pictures(30);
    let bitrate = || host.shared.abr_current_bps.load(Ordering::SeqCst);
    let clean = bitrate();
    assert_eq!(clean, 15_000_000);
    browser.lose_one_in = Some(10);
    browser.until("eased the bitrate", |_| bitrate() < clean);
    let keyframes = browser.keyframes;
    let from = browser.pictures.len();
    browser.run_for(Duration::from_secs(4));
    let pictures = browser.pictures.len() - from;
    assert!(pictures > 40, "the picture goes on: {pictures}");
    assert!(
        browser.keyframes - keyframes <= 8 + 8,
        "at most two asked for a second, and the encoder's own: {}",
        browser.keyframes - keyframes
    );
    let report = host.shared.session.lock().last_report().unwrap();
    assert!(report.frags_repaired > 0, "{report:?}");
    eprintln!(
        "LOSS pictures={pictures} keyframes={} {report:?}",
        browser.keyframes - keyframes
    );
}

/// The page is there and nothing reaches it. It says so by saying the same
/// again.
#[test]
fn a_picture_that_stops_arriving_lowers_the_bitrate() {
    let host = Host::start();
    let mut browser = host.paired(json!({}));
    browser.ready();
    browser.pictures(30);
    browser.run_for(Duration::from_millis(600));
    let bitrate = || host.shared.abr_current_bps.load(Ordering::SeqCst);
    assert_eq!(bitrate(), 15_000_000);
    browser.lose_one_in = Some(1);
    browser.until("eased the bitrate", |_| bitrate() < 15_000_000);
    browser.lose_one_in = None;
    browser.pictures(30);
}

/// Half a minute, most of it the controller's own waits, so run by hand:
/// `cargo test -p eternal-host --features browser-viewer --test
/// browser_viewer recovers -- --ignored`.
#[test]
#[ignore = "slow: waits out the bitrate controller's clean window"]
fn the_bitrate_recovers_once_the_losses_stop() {
    let host = Host::start();
    let mut browser = host.paired(json!({}));
    browser.ready();
    browser.pictures(30);
    let bitrate = || host.shared.abr_current_bps.load(Ordering::SeqCst);
    browser.lose_one_in = Some(10);
    browser.until("eased the bitrate", |_| bitrate() < 15_000_000);
    browser.lose_one_in = None;
    browser.run_for(Duration::from_secs(3));
    let low = bitrate();
    let from = Instant::now();
    browser.until("raised the bitrate again", |_| bitrate() > low);
    eprintln!("RECOVERY {low} -> {} after {:?}", bitrate(), from.elapsed());
}

#[test]
fn the_server_gives_out_its_page_and_takes_only_its_own_offers() {
    let host = Host::start();
    let page = host.page;
    let get = |path: &str, host: &str| {
        http(
            page,
            &format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        )
    };
    let own = page.to_string();
    let (status, headers, body) = get("/", &own);
    assert_eq!(status, 200);
    assert!(body.starts_with("<!doctype html>"));
    for header in [
        "content-type: text/html; charset=utf-8",
        "cache-control: no-store",
        "x-content-type-options: nosniff",
        "x-frame-options: deny",
        "content-security-policy: default-src 'self';",
    ] {
        assert!(headers.contains(header), "{header} in {headers}");
    }
    for (path, kind) in [
        ("/viewer.css", "text/css"),
        ("/viewer.js", "text/javascript"),
        ("/connection.js", "text/javascript"),
        ("/input.js", "text/javascript"),
    ] {
        let (status, headers, body) = get(path, &own);
        assert_eq!(status, 200, "{path}");
        assert!(
            headers.contains(&format!("content-type: {kind}")),
            "{headers}"
        );
        assert!(!body.is_empty());
    }
    assert_eq!(get("/", &format!("localhost:{}", page.port())).0, 200);
    assert_eq!(get("/", &format!("192.0.2.1:{}", page.port())).0, 421);
    assert_eq!(get("/", "example.com").0, 421);
    assert_eq!(get("/", &format!("example.com:{}", page.port())).0, 421);
    assert_eq!(get("/../Cargo.toml", &own).0, 404);
    assert_eq!(get("/offer", &own).0, 405);
    let (status, headers, _) = post(page, &format!("Host: {own}\r\n"), "");
    assert_eq!((status, headers.contains("nosniff")), (403, true));

    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let knows_no_delay = Rtc::builder().clear_codecs().enable_h264(true);
    let sdp = offer(&socket, knows_no_delay).1.to_sdp_string();
    let body = json!({ "sdp": sdp }).to_string();
    let ours = format!("Host: {own}\r\nOrigin: http://{own}\r\n");
    let json = "Content-Type: application/json\r\n";
    let elsewhere = format!("Host: {own}\r\nOrigin: http://example.com\r\n");
    assert_eq!(post(page, &(elsewhere + json), &body).0, 403);
    assert_eq!(post(page, &format!("Host: {own}\r\n{json}"), &body).0, 403);
    assert_eq!(
        post(
            page,
            &(ours.clone() + "Content-Type: text/plain\r\n"),
            &body
        )
        .0,
        415
    );
    let ours = ours + json;
    assert_eq!(post(page, &ours, "{\"sdp\":\"v=0\"}").0, 400);
    assert_eq!(post(page, &ours, "[]").0, 400);
    let long = json!({ "sdp": sdp.clone() + &"a=x\r\n".repeat(8000) }).to_string();
    assert_eq!(post(page, &ours, &long).0, 413);
    assert_eq!(post(page, &ours, &"x".repeat(200_000)).0, 413);

    // A browser that knows no playout delay is not sent one.
    let (status, _, answer) = post(page, &ours, &body);
    assert_eq!(status, 200);
    assert!(!answer.contains("playout-delay"), "{answer}");
    assert!(answer.contains("127.0.0.1"), "{answer}");
    let sdp = offer(&socket, plays_all()).1.to_sdp_string();
    let answer = post_offer(page, &sdp, &json!("no pass")).2;
    assert!(answer.contains("playout-delay"), "{answer}");

    // A request that never ends is hung up on.
    let mut slow = TcpStream::connect(page).unwrap();
    slow.set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    slow.write_all(format!("GET / HTTP/1.1\r\nHost: {own}\r\n").as_bytes())
        .unwrap();
    let started = Instant::now();
    let mut rest = Vec::new();
    let _ = slow.read_to_end(&mut rest);
    assert!(
        started.elapsed() < Duration::from_secs(12),
        "{:?}",
        started.elapsed()
    );
    assert!(!String::from_utf8_lossy(&rest).contains("200 OK"));
}

/// The port is only the viewer's: without it the app streams as ever.
#[test]
fn a_taken_port_leaves_only_the_viewer_off() {
    let _one = ONE_HOST.lock().unwrap_or_else(|error| error.into_inner());
    let taken = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let shared = SharedControl::new(0, DEFAULT_BITRATE_BPS);
    let error = BrowserViewer::start(port, shared).err().expect("taken");
    assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);

    let mut app = App::start(port, "info");
    let text = app.wait_for_log(&["The browser viewer is off", "UDP transport ready"]);
    assert!(text.contains("in_use=true"), "{text}");
}

/// The app itself, headless.
struct App {
    process: std::process::Child,
    dir: std::path::PathBuf,
    /// The pairing code, which only its terminal shows.
    code: mpsc::Receiver<String>,
}

impl App {
    fn start(page: u16, log: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("em-browser-{page}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stream = UdpSocket::bind("0.0.0.0:0")
            .and_then(|socket| socket.local_addr())
            .unwrap()
            .port();
        let mut process = std::process::Command::new(env!("CARGO_BIN_EXE_eternal-host"))
            .arg(stream.to_string())
            .env("APPDATA", &dir)
            .env("LOCALAPPDATA", dir.join("local"))
            .env("ETERNAL_KEYRING_IN_MEMORY", "1")
            .env("RUST_LOG", log)
            .env("ETERNAL_HEADLESS", "1")
            .env("ETERNAL_TRANSPORT_V3", "0")
            .env("ETERNAL_USB_DIRECT", "127.0.0.1:0")
            .env("ETERNAL_CAPTURE", "synthetic")
            .env("ETERNAL_SYNTH_SIZE", "640x360")
            .env("ETERNAL_ENCODER", "libx264")
            .env("ETERNAL_BROWSER_PORT", page.to_string())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let terminal = std::io::BufReader::new(process.stdout.take().unwrap());
        let (told, code) = mpsc::channel();
        std::thread::spawn(move || {
            for line in terminal.lines().map_while(Result::ok) {
                if let Some((_, code)) = line.split_once("pairing_code") {
                    let digits = code.chars().filter(char::is_ascii_digit);
                    let digits: String = digits.collect();
                    let _ = told.send(digits[digits.len() - 6..].to_string());
                }
            }
        });
        Self { process, dir, code }
    }

    fn log(&self) -> String {
        let file = "EternalMonitor/logs/eternal-host-session.log";
        let bytes = std::fs::read(self.dir.join(file)).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn wait_for_log(&mut self, lines: &[&str]) -> String {
        let deadline = Instant::now() + TIMED_OUT;
        loop {
            let log = self.log();
            if lines.iter().all(|line| log.contains(line)) {
                return log;
            }
            let running = self.process.try_wait().unwrap().is_none();
            assert!(running && Instant::now() < deadline, "{lines:?} in\n{log}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// At the most detailed level, the app's log has nothing a browser said or
/// was told, and not its address.
#[test]
fn a_log_never_quotes_a_browser() {
    use tracing_subscriber::layer::SubscriberExt;
    let _one = ONE_HOST.lock().unwrap_or_else(|error| error.into_inner());
    ffmpeg_next::init().unwrap();
    let free = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let mut app = App::start(port, "trace");
    app.wait_for_log(&["Browser viewer ready", "UDP transport ready"]);
    let page = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let code = app.code.recv_timeout(SOON).expect("a pairing code");
    let mut browser = Browser::connect(page);
    browser.login = Some(json!({
        "code": code, "remember": true, "input": true, "width": 1280, "height": 800,
    }));
    // What the library itself would say of the answer, from this side.
    let quoted = |browser: &mut Browser, keep: fn(&tracing::Metadata<'_>) -> bool| {
        let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
        struct Lines(Arc<std::sync::Mutex<Vec<u8>>>);
        impl Write for Lines {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let writer = Arc::clone(&lines);
        let subscriber = tracing_subscriber::registry()
            .with(tracing_subscriber::filter::filter_fn(keep))
            .with(tracing_subscriber::fmt::layer().with_writer(move || Lines(writer.clone())));
        tracing::subscriber::with_default(subscriber, || browser.pictures(5));
        let lines = lines.lock().unwrap();
        String::from_utf8_lossy(&lines).into_owned()
    };
    let library = quoted(&mut browser, |_| true);
    let kept = browser.ready()["saved"]["credential"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(library.contains("ready"), "this would prove nothing");
    // A picture of it typing, by the numbers in its events.
    for at in 0..5 {
        browser.send_input(json!([5, 0, 0, 0, 0, 0, 0, 0, 54321, 0, 0, 77_000 + at]));
    }
    assert!(!quoted(&mut browser, eternal_host::browser::may_log).contains("ChannelData"));
    let address = browser.socket.local_addr().unwrap().to_string();
    browser.leave();
    let log = app.wait_for_log(&["transport=browser"]);
    assert!(
        log.contains(" DEBUG ") || log.contains(" TRACE "),
        "all levels"
    );
    for said in [
        "ChannelData".into(),
        format!(r#""code":"{}"#, &code[..3]),
        format!(r#"\"code\":\"{}"#, &code[..3]),
        format!("{code}\\\""),
        format!("{code}\""),
        kept[..16].into(),
        kept[48..].into(),
        "ice-ufrag".into(),
        "fingerprint".into(),
        address,
    ] {
        assert!(!log.contains(&said), "{said:?} is in the log");
    }
    // Alone: a time of day can have these digits in it.
    assert!(
        !log.split(|c: char| !c.is_ascii_digit())
            .any(|number| number == "54321"),
        "what it typed is in the log"
    );
}

/// Settings > Advanced > Listen on, moved to another network while a
/// browser watches on this one.
#[cfg(debug_assertions)]
#[test]
fn a_view_ends_when_the_pc_leaves_its_network() {
    use eternal_host::network::{set_test_adapters, Adapter, Kind, ListenOn};
    let host = Host::start();
    let mut browser = host.paired(json!({}));
    browser.ready();
    browser.pictures(5);
    let mut waiting = Browser::connect(host.page);
    waiting.until("connected", |browser| browser.connected);
    // An address for documentation, which this machine cannot listen on.
    set_test_adapters(Some(vec![Adapter {
        name: "Elsewhere".into(),
        kind: Kind::Ethernet,
        up: true,
        gateway: true,
        ipv4: vec![Ipv4Addr::new(192, 0, 2, 77)],
    }]));
    let changed = Instant::now();
    *host.shared.listen_on.lock() = ListenOn::Adapter("Elsewhere".into());
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_eq!(browser.ended(), "network_changed");
        assert!(changed.elapsed() < Duration::from_secs(4));
        waiting.until("closed", |browser| browser.closed);
        host.wait_for_log("The browser viewer is off");
        assert!(TcpStream::connect(host.page).is_err());
        *host.shared.listen_on.lock() = ListenOn::default();
        host.wait_for_log("The browser viewer follows the chosen network");
        let mut again = host.paired(json!({}));
        again.ready();
        again.pictures(3);
    }));
    set_test_adapters(None);
    if let Err(failure) = ended {
        std::panic::resume_unwind(failure);
    }
}

/// A browser's link through the real transport loop, without the rest of the
/// viewer: it is let in as any client, gets each picture whole, and lowers
/// the bitrate with its losses.
#[test]
fn a_browser_link_gets_whole_pictures_and_a_say_in_the_bitrate() {
    let _one = ONE_HOST.lock().unwrap_or_else(|error| error.into_inner());
    std::env::set_var("ETERNAL_USB_DIRECT", "127.0.0.1:0");
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(browse_a_link());
}

async fn browse_a_link() {
    use eternal_host::encoder::NALUnit;
    use eternal_host::transport::{browser::Media, session, start_sender};
    use tokio::sync::mpsc as channel;
    let (port, shared) = on_a_free_port(DEFAULT_BITRATE_BPS);
    let token = shared.pairing.lock().token();
    shared.running.store(true, Ordering::SeqCst);
    let (nal_tx, nal_rx) = channel::channel(4);
    let (_audio_tx, audio_rx) = channel::channel(4);
    let (supervisor_tx, _supervisor_rx) = mpsc::channel();
    let transport = tokio::spawn(start_sender(
        nal_rx,
        audio_rx,
        port,
        shared.clone(),
        supervisor_tx,
        1,
    ));
    let mut link = shared.browsers.open();
    let hello = ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 5,
        listen_port: 0,
        decoder_caps: CAP_DECODE_H264,
        feature_caps: 0,
        screen_px_w: 1280,
        screen_px_h: 720,
        screen_pt_w: 1280,
        screen_pt_h: 720,
        refresh_hz: 60,
        device_name: "Browser".into(),
        device_id: 9,
        preferred_fps: 0,
        auth_token: token,
        pairing_code: 0,
    });
    let browser = async {
        let ack = loop {
            link.send(encode_control(0, 1, &hello)).await;
            let answer = tokio::time::timeout(Duration::from_millis(100), link.control.recv());
            if let Ok(Some(bytes)) = answer.await {
                if let Ok((_, ControlMessage::HelloAck(ack))) = parse_control(&bytes) {
                    break ack;
                }
            }
        };
        assert_eq!(ack.status, HelloStatus::Ok);
        assert_eq!(shared.session.lock().peer(), Some(link.peer()));
        // The PC answers first, then sends its pictures here.
        let answered = Instant::now();
        while shared.target_addr.lock().to_string() != "browser 1" {
            let there = answered.elapsed() < Duration::from_secs(5);
            assert!(there, "its pictures go to {}", shared.target_addr.lock());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // Larger than a datagram, and larger than an address not heard from
        // may be sent: its connection was checked already.
        let data = vec![0x65; session::UNANSWERED_MEDIA_BUDGET + 1];
        let address = data.as_ptr() as usize;
        let captured = Instant::now();
        let nal = NALUnit {
            data,
            timestamp: captured,
            sequence: 40,
            encode_duration_us: 0,
            is_keyframe: true,
            large_hevc: None,
        };
        nal_tx.send(nal).await.unwrap();
        let picture = loop {
            if let Media::Picture(picture) = link.media.next().await {
                break picture;
            }
        };
        assert_eq!(picture.data.as_ptr() as usize, address, "never copied");
        assert_eq!(picture.session_id, ack.session_id);
        assert_eq!((picture.frame_seq, picture.captured), (1, captured));

        // One packet in six is lost: two rungs down.
        for (seq, lost) in [(2, 0), (3, 200)] {
            let report = ControlMessage::ReceiverReport(ReceiverReport {
                stream_epoch: picture.stream_epoch,
                frags_received: 1000 * seq,
                frags_lost: lost,
                ..ReceiverReport::default()
            });
            link.send(encode_control(ack.session_id, seq, &report))
                .await;
        }
        while shared.abr_current_bps.load(Ordering::SeqCst) != 10_000_000 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Closing the link without a goodbye ends the session.
        drop(link);
        while shared.client_connected() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            shared.session.lock().last_end(),
            Some((ack.session_id, session::EndReason::LinkLost))
        );
    };
    tokio::time::timeout(Duration::from_secs(20), browser)
        .await
        .expect("in time");
    shared.stop();
    transport.await.unwrap().unwrap();
}

/// Second screen adds a display for a browser as for an iPad: it gets the
/// mirror at once, then the new screen in the same view. A fake display
/// stands in for the driver, as in `e2e_synthetic`.
#[cfg(debug_assertions)]
#[test]
fn a_browser_gets_the_second_screen() {
    use eternal_host::capture::second_screen::{self, fake::FakeDisplay};
    use eternal_host::control::{CaptureTarget, VddStatus};
    let memory = std::env::temp_dir().join(format!("em-browser-second-{}", std::process::id()));
    std::fs::create_dir_all(&memory).unwrap();
    let display = FakeDisplay::new(Some(Duration::from_secs(1)), Duration::from_secs(30));
    let host = Host::start_with(|shared| {
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        *shared.vdd_status.lock() = VddStatus::WaitingForClient;
        display.install(shared, &memory, std::time::SystemTime::now());
    });
    let status = || *host.shared.vdd_status.lock();
    let mut browser = host.paired(json!({}));
    browser.ready();
    browser.pictures(5);
    browser.until("moved to the second screen", |_| {
        status() == VddStatus::Active
    });
    browser.pictures(60);
    assert_eq!(browser.said.len(), 1, "one view: {:?}", browser.said);
    assert_eq!(display.toggles().len(), 1);
    browser.leave();
    let log = host.wait_for_log("transport=browser");
    assert!(
        log.contains("transport=browser mode=second_screen"),
        "{log}"
    );
    let shared = host.shared.clone();
    drop(host);
    second_screen::shut_down(&shared);
    second_screen::finish_saving(&shared);
    let _ = std::fs::remove_dir_all(&memory);
}

struct Relay(std::process::Child);

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn hosted() -> (Relay, u16, Host, eternal_host::browser::Door) {
    use std::process::{Command, Stdio};
    let mut relay = Relay(Command::new("node").current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["--input-type=module","-e",
            "import {relay} from './src/browser/relay/server.mjs'; const s=relay().listen(0,'127.0.0.1',()=>console.log(s.address().port))"])
        .stdout(Stdio::piped()).spawn().unwrap());
    let port: u16 = std::io::BufReader::new(relay.0.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap()
        .parse()
        .unwrap();
    let mut host = Host::start_with(|shared| {
        *shared.listen_on.lock() = eternal_host::network::ListenOn::Adapter("test".into());
    });
    host.viewer.take().unwrap().stop(SOON);
    host.viewer = Some(BrowserViewer::test_relay(port, host.shared.clone()).unwrap());
    let door = host.shared.pairing.lock().browser_door();
    door.set_enabled(true);
    let deadline = Instant::now() + SOON;
    while door.status() != "ready" {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    (relay, port, host, door)
}

/// Run with Node on PATH. The relay is local and lives only for this test.
#[test]
#[ignore = "requires Node for the local relay"]
fn a_hosted_browser_remembers_this_pc_and_can_be_removed() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use eternal_wire::v3::browser::Client;
    let (_relay, port, host, door) = hosted();
    let invite = door.begin().unwrap();
    let connect = |room: &str, secret: &str| {
        let mut client = Client::new(room, secret.as_bytes());
        let send = |data: &[u8]| {
            let until = Instant::now() + SOON;
            loop {
                let result = ureq::post(format!("http://127.0.0.1:{port}/v1/exchange"))
                    .send_json(json!({"room":room,"data":STANDARD.encode(data)}));
                match result {
                    Ok(mut reply) => {
                        let value: Value = reply.body_mut().read_json().unwrap();
                        break STANDARD.decode(value["data"].as_str().unwrap()).unwrap();
                    }
                    Err(ureq::Error::StatusCode(404)) if Instant::now() < until => {
                        std::thread::sleep(Duration::from_millis(25))
                    }
                    Err(ureq::Error::StatusCode(status)) => panic!("relay status {status}"),
                    _ => panic!("the relay did not answer"),
                }
            }
        };
        let challenge = send(&client.nonce());
        let point = send(&client.share(&challenge).unwrap());
        let mut browser = Browser::negotiate(Ipv4Addr::LOCALHOST, plays_all(), |offer| {
            let offer = client
                .offer(&point, offer.to_sdp_string().as_bytes())
                .unwrap();
            let answer = client.answer(&send(&offer)).unwrap();
            serde_json::from_slice(&answer).unwrap()
        });
        browser.login = Some(
            json!({"width":1280,"height":800,"browser":"Chrome","os":"Android","remember":true}),
        );
        browser
    };
    let mut first = connect(invite.address.split_once('#').unwrap().1, &invite.code);
    let saved = first.ready()["saved"].clone();
    first.pictures(10);
    assert!(door.invitation().is_none());
    assert_eq!(door.connected().as_deref(), Some("Chrome on Android"));
    first.leave();
    host.wait_for_log("transport=browser");
    let mut again = connect(
        saved["pass"].as_str().unwrap(),
        saved["credential"].as_str().unwrap(),
    );
    assert_eq!(again.ready()["saved"], saved);
    again.pictures(10);
    let saved = door.saved();
    assert_eq!(saved.len(), 1);
    assert!(door.remove(Some(saved[0].id)));
    // Lose the first half second of the goodbye. The reason should still
    // arrive when the session channel repeats it.
    let until = Instant::now() + Duration::from_millis(550);
    let mut discarded = 0;
    while Instant::now() < until {
        match again.socket.recv_from(&mut [0; 2048]) {
            Ok(_) => discarded += 1,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(error) => panic!("reading the goodbye: {error}"),
        }
    }
    assert!(discarded > 0);
    assert_eq!(again.ended(), "pairing_changed");
    assert!(door.saved().is_empty());
}

/// Package the viewer, then point ETERNAL_BROWSER_TEST_SITE at its directory.
#[test]
#[ignore = "requires the WebAssembly package, Node and Playwright"]
fn the_hosted_page_accepts_the_pcs_answer() {
    use std::process::{Command, Stdio};

    let (_relay, port, _host, door) = hosted();
    for engine in ["chromium", "firefox"] {
        let invite = door.begin().unwrap();
        let fragment = invite.qr.split_once('#').unwrap().1;
        let mut page = Command::new("node")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .arg("src/browser/web/check.cjs")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let config = json!({"engine":engine, "port":port, "fragment":fragment});
        serde_json::to_writer(page.stdin.take().unwrap(), &config).unwrap();
        assert!(page.wait().unwrap().success());
        assert!(door.invitation().is_none());
    }
}
