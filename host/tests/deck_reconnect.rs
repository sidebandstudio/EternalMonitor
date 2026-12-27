//! A device that comes back while its buttons were still talking to it, at
//! the real transport loop.
//!
//! The loop has many things that can be due: a timer, a notice, a piece of a
//! message. One that is due and then isn't sent is due again at once, comes
//! before everything else, and nothing after it ever has a turn. So besides
//! the answers this counts how often the loop goes around.

use std::net::UdpSocket;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eternal_host::control::SharedControl;
use eternal_host::deck::{book::Change, Deck};
use eternal_host::transport::probe;
use eternal_wire::v2::control::*;
use eternal_wire::v2::talk::TalkEnd;
use tokio::sync::mpsc;

const TOKEN: [u8; 16] = [0x22; 16];
const MS: Duration = Duration::from_millis(1);
/// Far more than the loop needs, with every timer it has, and far fewer than
/// one that never waits.
const TURNS_A_SECOND: u64 = 3_000;

struct Device {
    socket: UdpSocket,
    session: u32,
    number: u32,
    end: TalkEnd,
    /// Its Wi-Fi is gone.
    away: bool,
    has_pages: bool,
    pongs: usize,
}

impl Device {
    fn new(port: u16) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.connect(("127.0.0.1", port)).unwrap();
        socket.set_read_timeout(Some(2 * MS)).unwrap();
        Self {
            socket,
            session: 0,
            number: 0,
            end: TalkEnd::default(),
            away: false,
            has_pages: false,
            pongs: 0,
        }
    }

    fn send(&mut self, message: &ControlMessage) {
        self.number += 1;
        let datagram = encode_control(self.session, self.number, message);
        let _ = self.socket.send(&datagram);
    }

    fn connect(&mut self, nonce: u32) {
        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: nonce,
            listen_port: 0,
            decoder_caps: CAP_DECODE_H264,
            // All there is, so that everything that can be due takes part.
            feature_caps: !(FEATURE_TABLET | FEATURE_ONLY_DECK),
            screen_px_w: 1280,
            screen_px_h: 720,
            screen_pt_w: 1280,
            screen_pt_h: 720,
            refresh_hz: 60,
            device_name: "Test device".into(),
            device_id: 7,
            preferred_fps: 0,
            auth_token: TOKEN,
            pairing_code: 0,
        });
        *self = Self {
            socket: self.socket.try_clone().unwrap(),
            ..Self::new(self.socket.peer_addr().unwrap().port())
        };
        let started = Instant::now();
        while self.session == 0 {
            assert!(started.elapsed() < Duration::from_secs(10), "no answer");
            self.send(&hello);
            self.listen(50 * MS);
        }
    }

    fn listen(&mut self, long: Duration) {
        let until = Instant::now() + long;
        let mut bytes = [0; 2048];
        while Instant::now() < until {
            while let Some(talk) = (!self.away)
                .then(|| self.end.next(Instant::now()))
                .flatten()
            {
                self.send(&ControlMessage::Talk(talk));
            }
            let Ok(len) = self.socket.recv(&mut bytes) else {
                continue;
            };
            let Ok((header, message)) = parse_control(&bytes[..len]) else {
                continue;
            };
            match message {
                _ if self.away => {}
                ControlMessage::HelloAck(ack) if self.session == 0 => {
                    assert_eq!(ack.status, HelloStatus::Ok);
                    assert_ne!(ack.host_caps & HOSTCAP_DECK, 0);
                    self.session = ack.session_id;
                    return;
                }
                ControlMessage::Pong(_) => self.pongs += 1,
                ControlMessage::Talk(talk) if header.session_id == self.session => {
                    let said = self.end.hear(talk, Instant::now());
                    self.has_pages |= said.iter().any(|m| m.starts_with(b"{\"pages\""));
                }
                _ => {}
            }
        }
    }

    fn until_pages(&mut self) {
        let hello = br#"{"hello":{"v":1,"lang":"en"}}"#;
        self.end.say(hello, Instant::now());
        let started = Instant::now();
        while !self.has_pages {
            assert!(started.elapsed() < Duration::from_secs(20), "no buttons");
            self.listen(10 * MS);
        }
    }
}

/// How often the loop went around, for each second of `during`.
fn turns_a_second(port: u16, during: impl FnOnce()) -> u64 {
    let (started, before) = (Instant::now(), probe::turns(port));
    during();
    let turns = (probe::turns(port) - before) as f64;
    (turns / started.elapsed().as_secs_f64()) as u64
}

#[test]
fn a_device_that_comes_back_finds_its_buttons_and_the_loop_keeps_waiting() {
    eternal_host::clock::init();
    // No device on a cable takes part.
    std::env::set_var("ETERNAL_USB_DIRECT", "127.0.0.1:0");
    let port = {
        let free = UdpSocket::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().port()
    };
    let mut shared = SharedControl::new(port, 10_000_000);
    shared.deck = Arc::new(Deck::sample());
    shared.pairing.lock().configure(true, TOKEN);
    shared.running.store(true, Ordering::SeqCst);
    let (nal_tx, nal_rx) = mpsc::channel(4);
    let (_audio_tx, audio_rx) = mpsc::channel(4);
    let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
    let control = shared.clone();
    let transport = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(eternal_host::transport::start_sender(
            nal_rx,
            audio_rx,
            port,
            control,
            supervisor_tx,
            1,
        ))
    });

    let mut device = Device::new(port);
    device.connect(1);
    device.until_pages();
    let quiet = turns_a_second(port, || device.listen(500 * MS));
    assert!(quiet < TURNS_A_SECOND, "connected: {quiet}");

    // Its Wi-Fi goes while a button changes: that piece is never answered.
    device.away = true;
    let button = shared.deck.view().pages[0].buttons[0].id;
    let name = Some("Louder".to_string());
    let change = Change::Name { button, name };
    shared.deck.change(change).unwrap();
    let away = turns_a_second(port, || device.listen(600 * MS));
    assert!(away < TURNS_A_SECOND, "away: {away}");

    // It is back and says nothing about its buttons for a while.
    device.connect(2);
    let back = turns_a_second(port, || {
        for _ in 0..12 {
            device.send(&ControlMessage::Ping(Ping { t1_us: 1 }));
            device.listen(50 * MS);
        }
    });
    assert!(back < TURNS_A_SECOND, "back: {back}");
    assert!(device.pongs >= 10, "{} answers", device.pongs);
    device.until_pages();

    // Gone for good, with something still to say.
    let change = Change::Name { button, name: None };
    shared.deck.change(change).unwrap();
    shared.session.lock().disconnect(Instant::now());
    let gone = turns_a_second(port, || std::thread::sleep(400 * MS));
    assert!(gone < TURNS_A_SECOND, "gone: {gone}");

    shared.running.store(false, Ordering::SeqCst);
    shared.stop();
    drop(nal_tx);
    transport.join().unwrap().unwrap();
}
