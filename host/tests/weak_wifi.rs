//! A Wi-Fi that carries less than the PC sends: by the iPad's reports the
//! pictures wait, longer and longer. The PC then sends what arrives, and
//! nothing a second time but keyframes, until they come in time again.

use std::net::UdpSocket;
use std::sync::atomic::Ordering;
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use eternal_credstore::keyring::MemKeyring;
use eternal_credstore::{CredentialStore, NewRecord, StdDisk};
use eternal_host::encoder::NALUnit;
use eternal_host::transport::v3;
use eternal_wire::v2::control::{
    encode_control, parse_control, ControlMessage, Hello2, Nack, ReceiverReport, CAP_DECODE_H264,
    CONTROL_HEADER_SIZE, FEATURE_SUPPORTS_NACK,
};
use eternal_wire::v2::media::MediaHeader;
use eternal_wire::v2::PacketType;
use eternal_wire::v3::client::{Client, ClientConfig, ClientKey, ClientOutput};
use eternal_wire::v3::wire::{media_datagram, HelloPayload, RIGHT_SCREEN};
use eternal_wire::v3::{SeededRandom, Zeroizing};

#[path = "support/free_port.rs"]
mod free_port;
use free_port::on_a_free_port;

const PICTURE: Duration = Duration::from_micros(16_667);
const REPORT: Duration = Duration::from_millis(500);
/// 12 Mbps at 60 pictures a second.
const PICTURE_BYTES: usize = 25_000;
/// What arrives while pictures wait. 85 % of it is 9 Mbps: a rung of 8.
const ARRIVES_BPS: f64 = 10_600_000.0;

/// The PC, the iPad and the key of a private connection.
const HOST_ID: [u8; 16] = [0xB0; 16];
const IPAD_ID: [u8; 16] = [7; 16];
const KEY: [u8; 32] = [9; 32];

struct Ipad {
    socket: UdpSocket,
    host: String,
    session_id: u32,
    messages: u32,
    /// Its end of a private connection, and since when.
    private: Option<(Client, Instant)>,
    epoch: u32,
    highest: u32,
    fragments: u32,
    datagram_bytes: usize,
    /// The last picture that came whole, and its fragments.
    whole: (u32, u16),
    /// Fragments sent a second time.
    repairs: Vec<u32>,
}

impl Ipad {
    fn send(&mut self, message: &ControlMessage) {
        if let Some((client, start)) = &mut self.private {
            let packet_type = match message {
                ControlMessage::ReceiverReport(_) => PacketType::ReceiverReport,
                ControlMessage::Nack(_) => PacketType::Nack,
                _ => unreachable!(),
            };
            let body = &encode_control(0, 0, message)[CONTROL_HEADER_SIZE..];
            let sealed = client.seal(start.elapsed(), packet_type as u8, body);
            self.socket.send_to(&sealed.unwrap(), &self.host).unwrap();
            return;
        }
        self.messages += 1;
        let bytes = encode_control(self.session_id, self.messages, message);
        self.socket.send_to(&bytes, &self.host).unwrap();
    }

    /// Sends what the private connection has to say. The media that came.
    fn act(&mut self, outputs: Vec<ClientOutput>) -> Option<Vec<u8>> {
        let mut media = None;
        for output in outputs {
            match output {
                ClientOutput::Send(datagram) => {
                    self.socket.send_to(&datagram, &self.host).unwrap();
                }
                ClientOutput::Live { session_id, .. } => self.session_id = session_id,
                ClientOutput::Deliver {
                    session_id,
                    inner_type,
                    body,
                    ..
                } if inner_type == PacketType::Media as u8 => {
                    media = media_datagram(inner_type, session_id, &body);
                }
                _ => {}
            }
        }
        media
    }

    fn connect(&mut self, hello: &Hello2) {
        let deadline = Instant::now() + Duration::from_secs(10);
        if let Some((client, start)) = &mut self.private {
            let key = ClientKey {
                dev_id: IPAD_ID,
                k_dev: KEY,
            };
            let outputs = client.connect(start.elapsed(), key, v3::wall_us());
            self.act(outputs);
        }
        let mut buffer = [0; 2048];
        while self.session_id == 0 {
            assert!(Instant::now() < deadline, "no session");
            if let Some((client, start)) = &mut self.private {
                let outputs = client.poll(start.elapsed(), v3::wall_us());
                self.act(outputs);
                self.receive_until(Instant::now() + Duration::from_millis(20));
                continue;
            }
            self.send(&ControlMessage::Hello2(hello.clone()));
            if let Ok(len) = self.socket.recv(&mut buffer) {
                if let Ok((_, ControlMessage::HelloAck(ack))) = parse_control(&buffer[..len]) {
                    self.session_id = ack.session_id;
                }
            }
        }
    }

    fn receive_until(&mut self, end: Instant) {
        let mut buffer = [0; 2048];
        while Instant::now() < end {
            let Ok(len) = self.socket.recv(&mut buffer) else {
                continue;
            };
            let packet = match &mut self.private {
                None => buffer[..len].to_vec(),
                Some((client, start)) => {
                    let outputs =
                        client.handle_datagram(start.elapsed(), &buffer[..len], v3::wall_us());
                    match self.act(outputs) {
                        Some(packet) => packet,
                        None => continue,
                    }
                }
            };
            let Ok((header, _)) = MediaHeader::decode(&packet) else {
                continue;
            };
            if header.is_retransmit {
                self.repairs.push(header.frame_seq);
                continue;
            }
            self.epoch = header.stream_epoch;
            self.highest = header.frame_seq;
            self.fragments += 1;
            self.datagram_bytes = self.datagram_bytes.max(len);
            if header.frag_index + 1 == header.frag_count {
                self.whole = (header.frame_seq, header.frag_count);
            }
        }
    }

    fn report(&mut self, highest_seq: u32, frags_received: u32) {
        self.send(&ControlMessage::ReceiverReport(ReceiverReport {
            stream_epoch: self.epoch,
            highest_seq,
            frames_complete: highest_seq,
            frags_received,
            rtt_ms_x10: 10,
            ..ReceiverReport::default()
        }));
    }

    /// Whether the PC sends a fragment of the last whole picture again.
    fn gets_a_repair(&mut self) -> bool {
        let (frame_seq, frag_count) = self.whole;
        self.send(&ControlMessage::Nack(Nack {
            stream_epoch: self.epoch,
            frame_seq,
            frag_count,
            missing: vec![2],
        }));
        self.receive_until(Instant::now() + Duration::from_millis(150));
        self.repairs.contains(&frame_seq)
    }
}

/// Also when every message is sealed. One after the other: a process has only
/// one stream.
#[test]
fn pictures_that_wait_get_the_bitrate_that_arrives_and_no_repairs() {
    for private in [false, true] {
        pictures_wait(private);
    }
}

fn pictures_wait(private: bool) {
    let (port, shared) = on_a_free_port(15_000_000);
    let folder = std::env::temp_dir().join(format!("em-weak-wifi-{port}"));
    if private {
        let mut random = 0;
        let mut random = move || {
            random += 1;
            Box::new(SeededRandom::new(random)) as _
        };
        let disk = || StdDisk::new(&folder).unwrap();
        let (mut store, _) =
            CredentialStore::open(disk(), MemKeyring::flushing(), random()).unwrap();
        let record = NewRecord {
            dev_id: IPAD_ID,
            slot_id: [8; 16],
            key: Box::new(Zeroizing::new(KEY)),
            replaces: None,
            device_name: "Far away iPad".into(),
            rights: RIGHT_SCREEN,
        };
        store
            .add_pending(record, v3::wall_us() / 1_000_000)
            .unwrap();
        store.finalize(&IPAD_ID).unwrap();
        v3::enable_with(&shared, HOST_ID, disk(), store.into_parts().1, random);
    }
    shared.pairing.lock().required = false;
    shared.running.store(true, Ordering::SeqCst);
    let (nal_tx, nal_rx) = tokio::sync::mpsc::channel(16);
    let (_audio_tx, audio_rx) = tokio::sync::mpsc::channel(4);
    let (supervisor_tx, _supervisor_rx) = std_mpsc::channel();
    let sender_shared = shared.clone();
    let sender = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(eternal_host::transport::start_sender(
                nal_rx,
                audio_rx,
                port,
                sender_shared,
                supervisor_tx,
                1,
            ))
            .unwrap();
    });

    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(5)))
        .unwrap();
    let hello = Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 5,
        listen_port: socket.local_addr().unwrap().port(),
        decoder_caps: CAP_DECODE_H264,
        feature_caps: FEATURE_SUPPORTS_NACK,
        screen_px_w: 640,
        screen_px_h: 360,
        screen_pt_w: 640,
        screen_pt_h: 360,
        refresh_hz: 60,
        device_name: "Far away iPad".into(),
        device_id: 0,
        preferred_fps: 0,
        auth_token: [0; 16],
        pairing_code: 0,
    };
    let mut ipad = Ipad {
        socket,
        host: format!("127.0.0.1:{port}"),
        session_id: 0,
        messages: 0,
        private: None,
        epoch: 0,
        highest: 0,
        fragments: 0,
        datagram_bytes: 0,
        whole: (0, 0),
        repairs: Vec::new(),
    };
    if private {
        let hello = HelloPayload {
            listen_port: hello.listen_port,
            decoder_caps: hello.decoder_caps,
            feature_caps: hello.feature_caps,
            screen_px_w: hello.screen_px_w,
            screen_px_h: hello.screen_px_h,
            screen_pt_w: hello.screen_pt_w,
            screen_pt_h: hello.screen_pt_h,
            refresh_hz: hello.refresh_hz,
            device_name: hello.device_name.clone(),
            ..HelloPayload::default()
        };
        let random = Box::new(SeededRandom::new(99));
        let client = Client::new(ClientConfig::new(HOST_ID), hello, random);
        ipad.private = Some((client, Instant::now()));
    }
    ipad.connect(&hello);
    ipad.report(0, 0);

    let start = Instant::now();
    let encoder = std::thread::spawn(move || {
        for sequence in 0u32.. {
            let due = start + PICTURE * sequence;
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            let is_keyframe = sequence == 0;
            let mut data = vec![0xAA; PICTURE_BYTES];
            data[..5].copy_from_slice(&[0, 0, 0, 1, if is_keyframe { 0x65 } else { 0x41 }]);
            let picture = NALUnit {
                data,
                sequence: sequence.into(),
                timestamp: Instant::now(),
                encode_duration_us: 0,
                is_keyframe,
                large_hevc: None,
            };
            if nal_tx.blocking_send(picture).is_err() {
                break;
            }
        }
    });

    let mut beat = 0;
    let mut next_beat = |ipad: &mut Ipad| {
        beat += 1;
        ipad.receive_until(start + REPORT * beat);
    };
    for _ in 0..3 {
        next_beat(&mut ipad);
        ipad.report(ipad.highest, ipad.fragments);
    }
    // From here on nothing newer begins to arrive.
    let (highest, fragments, since) = (ipad.highest, ipad.fragments, Instant::now());
    assert!(
        ipad.gets_a_repair(),
        "a network that carries it, private: {private}"
    );
    assert_eq!(shared.abr_current_bps.load(Ordering::SeqCst), 15_000_000);

    let mut counted = fragments;
    for _ in 0..2 {
        next_beat(&mut ipad);
        let bits = since.elapsed().as_secs_f64() * ARRIVES_BPS;
        counted = fragments + (bits / 8.0 / ipad.datagram_bytes as f64) as u32;
        ipad.report(highest, counted);
    }
    assert!(!ipad.gets_a_repair(), "it would wait behind the pictures");
    assert_eq!(
        shared.abr_current_bps.load(Ordering::SeqCst),
        8_000_000,
        "85 % of the {} datagrams of {} bytes that arrived",
        counted - fragments,
        ipad.datagram_bytes
    );

    // They are in time again.
    next_beat(&mut ipad);
    ipad.report(ipad.highest, counted + 600);
    assert!(ipad.gets_a_repair(), "nothing waits any more");

    shared.stop();
    sender.join().unwrap();
    encoder.join().unwrap();
    if private {
        std::fs::remove_dir_all(folder).unwrap();
    }
}
