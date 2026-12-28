//! A disposable display and Secret Service are required. Run with
//! scripts/test-linux-mirror.sh, never against a person's desktop.
#![cfg(target_os = "linux")]

use std::net::UdpSocket;
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eternal_host::capture::linux::{Mirror, Options};
use eternal_host::control::{SharedControl, SupervisorCommand};
use eternal_host::transport::{session::Connections, v3};
use eternal_wire::reassembly::{AddOutcome, Reassembler};
use eternal_wire::v2::control::{
    encode_control, ControlMessage, InputEvent, CAP_DECODE_H264, CONTROL_HEADER_SIZE, FEATURE_DECK,
    FEATURE_WANTS_INPUT, HOSTCAP_AUDIO, HOSTCAP_DECK, HOSTCAP_KEYBOARD, HOSTCAP_PEN,
    HOSTCAP_POINTER, HOSTCAP_SCREEN_CONTROLS, HOSTCAP_USB,
};
use eternal_wire::v2::media::MediaHeader;
use eternal_wire::v2::PacketType;
use eternal_wire::v3::client::{Client, ClientConfig, ClientKey, ClientOutput};
use eternal_wire::v3::code::{CodeClient, CodeEvent};
use eternal_wire::v3::pairing::{PairResult, PairingClient};
use eternal_wire::v3::wire::{
    media_datagram, HelloPayload, PairHello, RIGHT_CONTROLS, RIGHT_SCREEN,
};
use eternal_wire::v3::{Id16, SystemRandom};
use x11rb::{
    connection::Connection,
    protocol::xproto::{ConnectionExt, CreateWindowAux, WindowClass},
};

fn pair(socket: &UdpSocket, code: u32) -> (Id16, ClientKey) {
    let exchange = |message: &[u8]| {
        socket.send(message).unwrap();
        let mut buffer = [0; 2048];
        let len = socket.recv(&mut buffer).unwrap();
        buffer[..len].to_vec()
    };
    let mut rng = SystemRandom::default();
    let mut client = CodeClient::new(code, "0.4.0", &mut rng);
    let slot = [7; 16];
    let mut ask = client.ask();
    let invitation = loop {
        match client.handle(&exchange(&ask), |_| slot, &mut rng).unwrap() {
            CodeEvent::Send(next) => ask = next,
            CodeEvent::Agreed(invitation) => break invitation,
            CodeEvent::Refused(why) => panic!("Pairing refused {why:?}"),
        }
    };
    let mut pairing = PairingClient::start_from(
        &invitation,
        &slot,
        "0.4.0",
        &PairHello {
            device_name: "Linux mirror test".into(),
            rights: RIGHT_SCREEN | RIGHT_CONTROLS,
        },
        socket.local_addr().unwrap().port(),
        &mut rng,
    )
    .unwrap();
    let reply = exchange(pairing.msg1());
    let accept = pairing.read_msg2(&reply).unwrap();
    let key = ClientKey {
        dev_id: accept.dev_id,
        k_dev: *accept.k_new,
    };
    let reply = exchange(&pairing.confirm(None).unwrap());
    assert!(matches!(
        pairing.handle_record(&reply),
        Some(PairResult::Done(_))
    ));
    (invitation.host_id, key)
}

// Keep a client window alive on the new display. A black frame cannot be
// mistaken for the white primary monitor, even on an idle desktop.
fn paint(color: &str) {
    if std::env::var("ETERNAL_TEST_DESKTOP").as_deref() == Ok("xorg") {
        thread_local! {static WINDOW:(x11rb::rust_connection::RustConnection,u32)={
            let (c,i)=x11rb::connect(None).unwrap();
            let screen=&c.setup().roots[i];
            let id=c.generate_id().unwrap();
            c.create_window(0,id,screen.root,1280,0,960,540,0,WindowClass::INPUT_OUTPUT,0,&CreateWindowAux::new().background_pixel(0).override_redirect(1)).unwrap().check().unwrap();
            c.map_window(id).unwrap().check().unwrap();
            (c,id)
        };}
        WINDOW.with(|(c, id)| {
            let rgb = u32::from_str_radix(&color[1..], 16).unwrap();
            c.change_window_attributes(
                *id,
                &x11rb::protocol::xproto::ChangeWindowAttributesAux::new().background_pixel(rgb),
            )
            .unwrap()
            .check()
            .unwrap();
            c.clear_area(false, *id, 0, 0, 0, 0)
                .unwrap()
                .check()
                .unwrap();
        });
        return;
    }
    let status = match std::env::var("ETERNAL_TEST_DESKTOP").as_deref() {
        Ok("xvfb") => Command::new("xsetroot").args(["-solid", color]).status(),
        Ok("sway-headless") => Command::new("swaymsg")
            .args(["output", "HEADLESS-1", "bg", color, "solid_color"])
            .status(),
        _ => panic!("Use scripts/test-linux-mirror.sh"),
    };
    assert!(status.unwrap().success());
}

#[test]
#[ignore = "requires an isolated display and Secret Service"]
fn encrypted_mirror_picks_up_desktop_changes_and_keeps_the_pairing() {
    let extended = std::env::var("ETERNAL_TEST_DESKTOP").as_deref() == Ok("xorg");
    if extended {
        assert!(Command::new("xsetroot")
            .args(["-solid", "white"])
            .status()
            .unwrap()
            .success());
    } else {
        paint("#000000");
    }
    ffmpeg_next::init().unwrap();
    eternal_host::clock::init();
    let bind = eternal_host::transport::bind_stream_socket(([127, 0, 0, 1], 0).into()).unwrap();
    let address = bind.local_addr().unwrap();
    let mut shared = SharedControl::new(address.port(), 5_000_000);
    // A disconnected adapter keeps the sender on loopback, so it takes
    // the pre-bound socket (including any packets waiting for startup).
    *shared.listen_on.lock() = eternal_host::network::ListenOn::Adapter("isolated test".into());
    *shared.stream_socket.lock() = Some(bind);
    let mirror = if extended {
        let options = Options::parse(
            [
                "--extend", "--size", "960x540", "--input", "--deck", "--sound",
            ]
            .into_iter()
            .map(String::from),
        )
        .unwrap();
        let display = Mirror::start(&mut shared, options).unwrap();
        assert_eq!(shared.capture_geometry.lock().unwrap().left, 1280);
        paint("#000000");
        display
    } else {
        Mirror::open(&mut shared).unwrap()
    };
    v3::enable(&shared);
    assert!(v3::paired(&shared).unwrap().unwrap().is_empty());
    assert_eq!(shared.session.lock().connections(), Connections::V3);
    let code = shared.pairing.lock().code();
    let (tx, rx) = mpsc::channel();
    let host = {
        let shared = shared.clone();
        let tx = tx.clone();
        std::thread::spawn(move || {
            eternal_host::supervisor::run(
                address.port(),
                shared,
                eternal_host::gpu::GpuInfo::software_fallback(),
                tx,
                rx,
            )
        })
    };
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.connect(address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let (id, key) = pair(&socket, code);
    let mut client = Client::new(
        ClientConfig::new(id),
        HelloPayload {
            device_name: "Linux mirror test".into(),
            device_id: 77,
            listen_port: socket.local_addr().unwrap().port(),
            decoder_caps: CAP_DECODE_H264,
            feature_caps: FEATURE_WANTS_INPUT | FEATURE_DECK,
            screen_px_w: 960,
            screen_px_h: 540,
            refresh_hz: 60,
            ..Default::default()
        },
        Box::<SystemRandom>::default(),
    );
    let codec = ffmpeg_next::decoder::find(ffmpeg_next::codec::Id::H264).unwrap();
    let mut decoder = ffmpeg_next::codec::Context::new_with_codec(codec)
        .decoder()
        .video()
        .unwrap();
    let mut frame = ffmpeg_next::frame::Video::empty();
    let mut assembler = Reassembler::new();
    let mut live = false;
    let mut changed_pixels = false;
    let pointer = extended.then(|| x11rb::connect(None).unwrap());
    let mut changed = false;
    let start = Instant::now();
    let mut outputs = client.connect(start.elapsed(), key, v3::wall_us());
    'receive: loop {
        assert!(
            start.elapsed() < Duration::from_secs(12),
            "No video or input response. Pixels changed = {changed_pixels}"
        );
        mirror.check().unwrap();
        for output in outputs {
            match output {
                ClientOutput::Send(packet) => {
                    socket.send(&packet).unwrap();
                }
                ClientOutput::Live { accept, .. } => {
                    if extended {
                        assert_eq!(accept.rights, RIGHT_SCREEN | RIGHT_CONTROLS);
                        let required = HOSTCAP_KEYBOARD | HOSTCAP_AUDIO | HOSTCAP_DECK;
                        assert_eq!(accept.host_caps & required, required);
                        for (id, kind) in [
                            (1, eternal_host::input::KIND_MOUSE_ABS),
                            (2, eternal_host::input::KIND_KEY),
                        ] {
                            let control = ControlMessage::InputEvent(InputEvent {
                                input_ver: 1,
                                kind,
                                phase: if id == 1 { 1 } else { 0 },
                                buttons: 0,
                                event_id: id,
                                x_norm: 65535,
                                y_norm: 65535,
                                pressure_x1000: 0,
                                scroll_dx: 0,
                                scroll_dy: 0,
                                keycode: 4,
                                modifiers: 0,
                                client_time_us: 1000,
                                tilt_x: 0,
                                tilt_y: 0,
                            });
                            let packet = encode_control(accept.session_id, id, &control);
                            let sealed = client
                                .seal(
                                    start.elapsed(),
                                    PacketType::InputEvent as u8,
                                    &packet[CONTROL_HEADER_SIZE..],
                                )
                                .unwrap();
                            socket.send(&sealed).unwrap();
                        }
                    } else {
                        assert_eq!(accept.rights, RIGHT_SCREEN);
                        assert_eq!(
                            accept.host_caps
                                & (HOSTCAP_AUDIO
                                    | HOSTCAP_DECK
                                    | HOSTCAP_KEYBOARD
                                    | HOSTCAP_PEN
                                    | HOSTCAP_POINTER
                                    | HOSTCAP_SCREEN_CONTROLS
                                    | HOSTCAP_USB),
                            0
                        );
                    }
                    live = true;
                }
                ClientOutput::Deliver {
                    session_id,
                    inner_type,
                    body,
                    ..
                } if inner_type == PacketType::Media as u8 => {
                    let packet = media_datagram(inner_type, session_id, &body).unwrap();
                    let (header, payload) = MediaHeader::decode(&packet).unwrap();
                    let AddOutcome::Completed(data) =
                        assembler.add_media(header, payload, Instant::now())
                    else {
                        continue;
                    };
                    decoder
                        .send_packet(&ffmpeg_next::Packet::copy(&data))
                        .unwrap();
                    while decoder.receive_frame(&mut frame).is_ok() {
                        assert_eq!((frame.width(), frame.height()), (960, 540));
                        let luma = frame.data(0)[32 * frame.stride(0) + 32];
                        if changed && luma > 220 {
                            changed_pixels = true;
                            if let Some((c, i)) = &pointer {
                                let pos = c
                                    .query_pointer(c.setup().roots[*i].root)
                                    .unwrap()
                                    .reply()
                                    .unwrap();
                                let keys = c.query_keymap().unwrap().reply().unwrap();
                                // Linux KEY_A (30) + XKB's offset of 8.
                                if (pos.root_x, pos.root_y) != (2239, 539) || keys.keys[4] & 64 == 0
                                {
                                    continue;
                                }
                            }
                            break 'receive;
                        }
                        if live && !changed && luma < 30 {
                            paint("#ffffff");
                            changed = true;
                        }
                    }
                }
                _ => {}
            }
        }
        let mut buffer = [0; 2048];
        let n = socket.recv(&mut buffer).unwrap();
        outputs = client.handle_datagram(start.elapsed(), &buffer[..n], v3::wall_us());
    }
    tx.send(SupervisorCommand::Shutdown).unwrap();
    host.join().unwrap();
    if let Some((c, _)) = &pointer {
        for _ in 0..100 {
            if c.query_keymap().unwrap().reply().unwrap().keys[4] & 64 == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            c.query_keymap().unwrap().reply().unwrap().keys[4] & 64,
            0,
            "keyboard release on shutdown"
        );
    }
    drop(shared);
    drop(mirror);
    if extended {
        let (c, i) = x11rb::connect(None).unwrap();
        let screen = &c.setup().roots[i];
        assert_eq!(
            (screen.width_in_pixels, screen.height_in_pixels),
            (1280, 720)
        );
        assert_eq!(
            x11rb::protocol::randr::get_monitors(&c, screen.root, true)
                .unwrap()
                .reply()
                .unwrap()
                .monitors
                .len(),
            1
        );
    }
    let reopened = SharedControl::new(address.port(), 5_000_000);
    v3::enable(&reopened);
    assert_eq!(v3::paired(&reopened).unwrap().unwrap().len(), 1);
}
