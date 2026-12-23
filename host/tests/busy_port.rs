//! The stream keeps its turns when many packets arrive, and the connected
//! device's packets go before the others.
//!
//! The real transport loop on a runtime with one thread. The test sends all
//! packets before it lets the loop run, so they wait together, and counts
//! the rounds of the loop instead of measuring time.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eternal_host::audio::{AudioPacket, AudioStats, SessionPacket};
use eternal_host::encoder::NALUnit;
use eternal_host::transport::{probe, start_sender};
use eternal_wire::v2::control::{
    encode_control, parse_control, ControlMessage, Hello2, Nack, Ping, CAP_DECODE_H264,
    FEATURE_SUPPORTS_NACK, FEATURE_WANTS_AUDIO,
};
use eternal_wire::v2::media::MediaHeader;
use eternal_wire::v2::{classify, Classified};
use tokio::sync::mpsc;

#[path = "support/free_port.rs"]
mod free_port;

const OTHERS: usize = 6_000;
const OVERSIZED: usize = 800;
/// The most rounds the loop may take until what the test waits for has gone
/// out. One round for each packet would be far more. Three frames need three
/// turns of 16 packets, and the oversized packets 25 rounds.
const ROUNDS: u64 = 120;

struct Ipad {
    socket: UdpSocket,
    host: SocketAddr,
    session_id: u32,
    msg_seq: u32,
}

impl Ipad {
    fn send(&mut self, message: &ControlMessage) {
        self.msg_seq += 1;
        let bytes = encode_control(self.session_id, self.msg_seq, message);
        self.socket.send_to(&bytes, self.host).unwrap();
    }

    /// Lets the loop run until `found` says yes to a datagram from the PC.
    async fn hears(&self, what: &str, mut found: impl FnMut(&[u8]) -> bool) {
        let limit = Instant::now() + Duration::from_secs(20);
        let mut bytes = [0; 2048];
        loop {
            while let Ok(len) = self.socket.recv(&mut bytes) {
                if found(&bytes[..len]) {
                    return;
                }
            }
            assert!(Instant::now() < limit, "no {what}");
            tokio::task::yield_now().await;
        }
    }
}

fn frame(n: u8) -> NALUnit {
    NALUnit {
        data: vec![0, 0, 0, 1, if n == 0 { 0x65 } else { 0x41 }, n],
        sequence: n.into(),
        timestamp: Instant::now(),
        encode_duration_us: 0,
        is_keyframe: n == 0,
    }
}

fn media(bytes: &[u8]) -> Option<MediaHeader> {
    MediaHeader::decode(bytes).ok().map(|(header, _)| header)
}

#[tokio::test]
async fn picture_sound_and_the_device_keep_their_turns_when_many_packets_arrive() {
    eternal_host::clock::init();
    // Never reach a real iPad over USB.
    std::env::set_var("ETERNAL_USB_DIRECT", "127.0.0.1:0");
    let (port, shared) = free_port::on_a_free_port(15_000_000);
    shared.pairing.lock().required = false;
    shared.audio_enabled.store(true, Ordering::SeqCst);
    shared.running.store(true, Ordering::SeqCst);
    let audio = AudioStats::started("test");
    let stream = audio.stream;
    eternal_host::stats::PIPELINE_STATS.lock().audio = audio;
    let (nal_tx, nal_rx) = mpsc::channel(4);
    let (audio_tx, audio_rx) = mpsc::channel(4);
    let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
    let control = shared.clone();
    let transport = tokio::spawn(async move {
        start_sender(nal_rx, audio_rx, port, control, supervisor_tx, 1)
            .await
            .unwrap();
    });

    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let mut ipad = Ipad {
        socket,
        host: SocketAddr::from(([127, 0, 0, 1], port)),
        session_id: 0,
        msg_seq: 0,
    };
    ipad.send(&ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 1,
        listen_port: ipad.socket.local_addr().unwrap().port(),
        decoder_caps: CAP_DECODE_H264,
        feature_caps: FEATURE_SUPPORTS_NACK | FEATURE_WANTS_AUDIO,
        screen_px_w: 1280,
        screen_px_h: 720,
        screen_pt_w: 1280,
        screen_pt_h: 720,
        refresh_hz: 60,
        device_name: "Busy port iPad".into(),
        device_id: 0,
        preferred_fps: 0,
        auth_token: [0; 16],
        pairing_code: 0,
    }));
    let mut session_id = 0;
    ipad.hears("answer", |bytes| match parse_control(bytes) {
        Ok((_, ControlMessage::HelloAck(ack))) => {
            session_id = ack.session_id;
            true
        }
        _ => false,
    })
    .await;
    ipad.session_id = session_id;
    ipad.send(&ControlMessage::Ping(Ping { t1_us: 1 }));
    nal_tx.try_send(frame(0)).unwrap();
    let mut stream_epoch = 0;
    ipad.hears("first frame", |bytes| {
        media(bytes).is_some_and(|header| {
            stream_epoch = header.stream_epoch;
            true
        })
    })
    .await;

    let other = UdpSocket::bind("127.0.0.1:0").unwrap();

    // A repair request and a sign of life, sent after packets larger than
    // the loop reads. Windows reports each of those as an error.
    let before = probe::turns(port);
    for _ in 0..OVERSIZED {
        other.send_to(&[0xFF; 3_000], ipad.host).unwrap();
    }
    ipad.send(&ControlMessage::Nack(Nack {
        stream_epoch,
        frame_seq: 1,
        frag_count: 1,
        missing: vec![0],
    }));
    ipad.send(&ControlMessage::Ping(Ping { t1_us: 42 }));
    let (mut repaired, mut answered) = (false, false);
    ipad.hears("repair and answer", |bytes| {
        repaired |= media(bytes).is_some_and(|header| header.is_retransmit);
        answered |=
            matches!(parse_control(bytes), Ok((_, ControlMessage::Pong(pong))) if pong.t1_us == 42);
        repaired && answered
    })
    .await;
    let rounds = probe::turns(port) - before;
    assert!(
        rounds <= ROUNDS,
        "{rounds} rounds before the device's packets"
    );

    // Picture and sound, while packets wait.
    let before = probe::turns(port);
    for _ in 0..OTHERS {
        other.send_to(&[0xFF], ipad.host).unwrap();
    }
    let other = other.local_addr().unwrap();
    while probe::taken_from(other) == 0 {
        assert!(probe::turns(port) - before <= ROUNDS, "no packet handled");
        tokio::task::yield_now().await;
    }
    for n in 1..=3 {
        nal_tx.try_send(frame(n)).unwrap();
    }
    audio_tx
        .try_send(SessionPacket {
            session_id,
            stream,
            packet: AudioPacket {
                seq: 1,
                capture_ts_us: eternal_host::clock::host_now_us(),
                discontinuity: false,
                opus: vec![7; 40],
            },
        })
        .unwrap();
    let (mut frames, mut sounds) = (0, 0);
    ipad.hears("picture and sound", |bytes| {
        match classify(bytes) {
            Classified::Media { .. } => frames += 1,
            Classified::Audio { .. } => sounds += 1,
            _ => {}
        }
        frames == 3 && sounds == 1
    })
    .await;
    let rounds = probe::turns(port) - before;
    assert!(
        rounds <= ROUNDS,
        "{rounds} rounds before the picture and the sound"
    );

    shared.stop();
    transport.await.unwrap();
}
