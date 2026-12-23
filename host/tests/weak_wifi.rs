//! A Wi-Fi that carries less than the PC sends: by the iPad's reports the
//! pictures wait, longer and longer. The PC then sends what arrives, and
//! nothing a second time but keyframes, until they come in time again.

use std::net::UdpSocket;
use std::sync::atomic::Ordering;
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use eternal_host::encoder::NALUnit;
use eternal_wire::v2::control::{
    encode_control, parse_control, ControlMessage, Hello2, Nack, ReceiverReport, CAP_DECODE_H264,
    FEATURE_SUPPORTS_NACK,
};
use eternal_wire::v2::media::MediaHeader;

#[path = "support/free_port.rs"]
mod free_port;
use free_port::on_a_free_port;

const PICTURE: Duration = Duration::from_micros(16_667);
const REPORT: Duration = Duration::from_millis(500);
/// 12 Mbps at 60 pictures a second.
const PICTURE_BYTES: usize = 25_000;
/// What arrives while pictures wait. 85 % of it is 9 Mbps: a rung of 8.
const ARRIVES_BPS: f64 = 10_600_000.0;

struct Ipad {
    socket: UdpSocket,
    host: String,
    session_id: u32,
    messages: u32,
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
        self.messages += 1;
        let bytes = encode_control(self.session_id, self.messages, message);
        self.socket.send_to(&bytes, &self.host).unwrap();
    }

    fn receive_until(&mut self, end: Instant) {
        let mut buffer = [0; 2048];
        while Instant::now() < end {
            let Ok(len) = self.socket.recv(&mut buffer) else {
                continue;
            };
            let Ok((header, _)) = MediaHeader::decode(&buffer[..len]) else {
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

#[test]
fn pictures_that_wait_get_the_bitrate_that_arrives_and_no_repairs() {
    let (port, shared) = on_a_free_port(15_000_000);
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
    let hello = ControlMessage::Hello2(Hello2 {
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
    });
    let mut ipad = Ipad {
        socket,
        host: format!("127.0.0.1:{port}"),
        session_id: 0,
        messages: 0,
        epoch: 0,
        highest: 0,
        fragments: 0,
        datagram_bytes: 0,
        whole: (0, 0),
        repairs: Vec::new(),
    };
    let mut buffer = [0; 2048];
    let deadline = Instant::now() + Duration::from_secs(10);
    ipad.session_id = loop {
        assert!(Instant::now() < deadline, "no HELLO_ACK");
        ipad.send(&hello);
        if let Ok(len) = ipad.socket.recv(&mut buffer) {
            if let Ok((_, ControlMessage::HelloAck(ack))) = parse_control(&buffer[..len]) {
                break ack.session_id;
            }
        }
    };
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
    assert!(ipad.gets_a_repair(), "a network that carries it");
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
}
