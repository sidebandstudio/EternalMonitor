//! The stream keeps its turns when many packets arrive, and the connected
//! device's packets go before the others.
//!
//! The real transport loop on a runtime with one thread. The test sends all
//! packets before it lets the loop run, so they wait together, and counts
//! the rounds of the loop instead of measuring time.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eternal_credstore::keyring::MemKeyring;
use eternal_credstore::{CredentialStore, NewRecord, StdDisk};
use eternal_host::audio::{AudioPacket, AudioStats, SessionPacket};
use eternal_host::control::SharedControl;
use eternal_host::encoder::NALUnit;
use eternal_host::transport::{probe, start_sender, v3};
use eternal_wire::v2::control::{
    encode_control, parse_control, ControlMessage, Hello2, Nack, Ping, CAP_DECODE_H264,
    CONTROL_HEADER_SIZE, FEATURE_SUPPORTS_NACK, FEATURE_WANTS_AUDIO,
};
use eternal_wire::v2::media::MediaHeader;
use eternal_wire::v2::{classify, Classified, CommonPrefix, PacketType};
use eternal_wire::v3::client::{Client, ClientConfig, ClientKey, ClientOutput};
use eternal_wire::v3::wire::{media_datagram, HelloPayload, RIGHT_CONTROLS, RIGHT_SCREEN};
use eternal_wire::v3::{Id16, SeededRandom, Zeroizing};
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
    /// Seals what it says and opens what it hears, on a private connection.
    private: Option<Client>,
    start: Instant,
}

impl Ipad {
    fn send(&mut self, message: &ControlMessage) {
        self.msg_seq += 1;
        let mut bytes = encode_control(self.session_id, self.msg_seq, message);
        if let Some(client) = &mut self.private {
            let body = &bytes[CONTROL_HEADER_SIZE..];
            bytes = client.seal(self.start.elapsed(), bytes[3], body).unwrap();
        }
        self.socket.send_to(&bytes, self.host).unwrap();
    }

    /// What a datagram from the PC says, as an unsealed one.
    fn opens(&mut self, datagram: &[u8]) -> Vec<Vec<u8>> {
        let Some(client) = &mut self.private else {
            return vec![datagram.to_vec()];
        };
        let heard = client.handle_datagram(self.start.elapsed(), datagram, v3::wall_us());
        self.acts(heard)
    }

    fn acts(&mut self, outputs: Vec<ClientOutput>) -> Vec<Vec<u8>> {
        let mut heard = Vec::new();
        for output in outputs {
            match output {
                ClientOutput::Send(datagram) => {
                    self.socket.send_to(&datagram, self.host).unwrap();
                }
                ClientOutput::Live { session_id, .. } => self.session_id = session_id,
                ClientOutput::Deliver {
                    session_id,
                    inner_type,
                    body,
                    ..
                } => heard.extend(
                    media_datagram(inner_type, session_id, &body)
                        .or_else(|| control_datagram(inner_type, session_id, &body)),
                ),
                _ => {}
            }
        }
        heard
    }

    /// Lets the loop run until `found` says yes to a datagram from the PC.
    async fn hears(&mut self, what: &str, mut found: impl FnMut(&[u8]) -> bool) {
        let limit = Instant::now() + Duration::from_secs(20);
        let mut bytes = [0; 2048];
        loop {
            while let Ok(len) = self.socket.recv(&mut bytes) {
                if self.opens(&bytes[..len]).iter().any(|bytes| found(bytes)) {
                    return;
                }
            }
            assert!(Instant::now() < limit, "no {what}");
            tokio::task::yield_now().await;
        }
    }
}

fn control_datagram(inner_type: u8, session_id: u32, body: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0; CONTROL_HEADER_SIZE];
    CommonPrefix {
        packet_type: PacketType::from_u8(inner_type)?,
        flags: 0,
        payload_len: (CONTROL_HEADER_SIZE - 8 + body.len()) as u16,
    }
    .encode_into(&mut out);
    out[8..12].copy_from_slice(&session_id.to_le_bytes());
    out.extend_from_slice(body);
    Some(out)
}

const HOST_ID: Id16 = [0xB0; 16];
const DEVICE: Id16 = [0x21; 16];
const KEY: [u8; 32] = [0x21; 32];

/// Turns private connections on, with one paired device. The folder holds
/// the pairings.
fn take_private(shared: &SharedControl) -> std::path::PathBuf {
    let folder = std::env::temp_dir().join(format!("em-busy-port-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let (mut store, _) = CredentialStore::open(
        StdDisk::new(&folder).unwrap(),
        MemKeyring::flushing(),
        Box::new(SeededRandom::new(3)),
    )
    .unwrap();
    let record = NewRecord {
        dev_id: DEVICE,
        slot_id: [2; 16],
        key: Box::new(Zeroizing::new(KEY)),
        replaces: None,
        device_name: "Busy port iPad".into(),
        rights: RIGHT_SCREEN | RIGHT_CONTROLS,
    };
    store
        .add_pending(record, v3::wall_us() / 1_000_000)
        .unwrap();
    store.finalize(&DEVICE).unwrap();
    let keyring = store.into_parts().1;
    let disk = StdDisk::new(&folder).unwrap();
    v3::enable_with(shared, HOST_ID, disk, keyring, || {
        Box::new(SeededRandom::new(5))
    });
    folder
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

/// They share the sound's statistics.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn run(private: bool) {
    let _one = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(keep_turns(private));
}

#[test]
fn picture_sound_and_the_device_keep_their_turns_when_many_packets_arrive() {
    run(false);
}

#[test]
fn a_private_connection_keeps_the_same_turns() {
    run(true);
}

async fn keep_turns(private: bool) {
    eternal_host::clock::init();
    // Never reach a real iPad over USB.
    std::env::set_var("ETERNAL_USB_DIRECT", "127.0.0.1:0");
    let (port, shared) = free_port::on_a_free_port(15_000_000);
    shared.pairing.lock().required = false;
    let folder = private.then(|| take_private(&shared));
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
        private: None,
        start: Instant::now(),
    };
    let listen_port = ipad.socket.local_addr().unwrap().port();
    let feature_caps = FEATURE_SUPPORTS_NACK | FEATURE_WANTS_AUDIO;
    if private {
        let hello = HelloPayload {
            listen_port,
            decoder_caps: CAP_DECODE_H264,
            feature_caps,
            screen_px_w: 1280,
            screen_px_h: 720,
            screen_pt_w: 1280,
            screen_pt_h: 720,
            refresh_hz: 60,
            device_name: "Busy port iPad".into(),
            ..Default::default()
        };
        let config = ClientConfig::new(HOST_ID);
        let mut client = Client::new(config, hello, Box::new(SeededRandom::new(7)));
        let key = ClientKey {
            dev_id: DEVICE,
            k_dev: KEY,
        };
        let first = client.connect(ipad.start.elapsed(), key, v3::wall_us());
        ipad.private = Some(client);
        ipad.acts(first);
        // The PC's first sealed word makes the session live.
        ipad.hears("sealed word", |_| true).await;
        assert_ne!(ipad.session_id, 0);
    } else {
        ipad.send(&ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 1,
            listen_port,
            decoder_caps: CAP_DECODE_H264,
            feature_caps,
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
    }
    let session_id = ipad.session_id;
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
    if let Some(folder) = folder {
        let _ = std::fs::remove_dir_all(folder);
    }
}
