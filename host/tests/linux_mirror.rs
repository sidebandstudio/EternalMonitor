//! A disposable display and Secret Service are required. Run with
//! scripts/test-linux-mirror.sh, never against a person's desktop.
#![cfg(target_os = "linux")]

use std::net::UdpSocket;
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eternal_host::capture::linux::{install, Options};
use eternal_host::control::{SharedControl, SupervisorCommand};
use eternal_host::transport::{probe, session::Connections, v3};
use eternal_wire::reassembly::{AddOutcome, Reassembler};
use eternal_wire::v2::control::{
    encode_control, parse_control, ControlMessage, InputEvent, KeyframeReason, KeyframeRequest,
    ReceiverReport, CAP_DECODE_H264, CONTROL_HEADER_SIZE, FEATURE_DECK, FEATURE_DRAWS_POINTER,
    FEATURE_MEDIA_SIZE, FEATURE_WANTS_INPUT, HOSTCAP_AUDIO, HOSTCAP_DECK, HOSTCAP_KEYBOARD,
    HOSTCAP_MEDIA_SIZE, HOSTCAP_PEN, HOSTCAP_POINTER, HOSTCAP_SCREEN_CONTROLS, HOSTCAP_USB,
    MIN_MEDIA_DGRAM, POINTER_VISIBLE,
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

// Decode the control payload inside an authenticated v3 record.
fn control(kind: u8, session_id: u32, body: &[u8]) -> ControlMessage {
    let mut packet = vec![0; CONTROL_HEADER_SIZE + body.len()];
    eternal_wire::v2::CommonPrefix {
        packet_type: PacketType::from_u8(kind).unwrap(),
        flags: 0,
        payload_len: body.len().try_into().unwrap(),
    }
    .encode_into(&mut packet);
    packet[8..12].copy_from_slice(&session_id.to_le_bytes());
    packet[CONTROL_HEADER_SIZE..].copy_from_slice(body);
    parse_control(&packet).unwrap().1
}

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
        Ok("xvfb" | "xvfb-translated") => Command::new("xsetroot").args(["-solid", color]).status(),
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
    let options = if extended {
        Options::parse(
            [
                "--extend", "--size", "960x540", "--input", "--deck", "--sound",
            ]
            .into_iter()
            .map(String::from),
        )
        .unwrap()
    } else {
        Options::default()
    };
    install(&mut shared, Some(options), &Default::default()).unwrap();
    let assert_idle = || {
        assert!(shared.capture_geometry.lock().is_none());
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
    };
    assert_idle();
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
    // Completing pairing is not an invitation to extend the desktop.
    assert_idle();
    // A router translates the device's UDP source port. The old app still
    // advertises its local port, unreachable from the PC. Catch those
    // packets separately so this also checks the initial destination.
    let unreachable = (std::env::var("ETERNAL_TEST_DESKTOP").as_deref() == Ok("xvfb-translated"))
        .then(|| UdpSocket::bind("127.0.0.1:0").unwrap());
    let mut previous_sent = 0;
    let mut first_media = true;
    let mut attempts = [1200, MIN_MEDIA_DGRAM].into_iter();
    let mut client = Client::new(
        ClientConfig::new(id),
        HelloPayload {
            device_name: "Linux mirror test".into(),
            device_id: 77,
            // A single-socket iPad uses the observed source port, even behind NAT.
            // Also keep coverage for a client advertising its own media port.
            listen_port: if extended {
                0
            } else {
                unreachable
                    .as_ref()
                    .unwrap_or(&socket)
                    .local_addr()
                    .unwrap()
                    .port()
            },
            decoder_caps: CAP_DECODE_H264,
            feature_caps: FEATURE_WANTS_INPUT
                | FEATURE_DECK
                | if unreachable.is_some() {
                    FEATURE_MEDIA_SIZE
                } else {
                    0
                }
                | if extended { FEATURE_DRAWS_POINTER } else { 0 },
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
    let mut shape = None;
    let mut pieces = Vec::new();
    let mut pointer_seen = false;
    let mut pointer_left = false;
    let mut changed = false;
    let mut sent_input = false;
    let start = Instant::now();
    let mut outputs = client.connect(start.elapsed(), key, v3::wall_us());
    socket
        .set_read_timeout(Some(Duration::from_millis(40)))
        .unwrap();
    let mut next_ping = Instant::now();
    // Leave the extended display before acknowledging the first cursor.
    // A stuck repeat timer used to take every turn ahead of the video.
    #[derive(Debug)]
    enum CursorTrip {
        Waiting,
        Leaving,
        Hidden(Instant, u64),
        WaitingForGray,
        Returned,
    }
    let mut trip = CursorTrip::Waiting;
    let warp = |x, y| {
        let (c, i) = pointer.as_ref().expect("an extended display");
        c.warp_pointer(0u32, c.setup().roots[*i].root, 0, 0, 0, 0, x, y)
            .unwrap()
            .check()
            .unwrap();
    };
    let report_shape = |client: &mut Client, session_id, id| {
        let message = ControlMessage::ReceiverReport(ReceiverReport {
            pointer_shape_id: id,
            ..Default::default()
        });
        let packet = encode_control(session_id, 3, &message);
        let report = client
            .seal(
                start.elapsed(),
                PacketType::ReceiverReport as u8,
                &packet[CONTROL_HEADER_SIZE..],
            )
            .unwrap();
        socket.send(&report).unwrap();
    };
    'receive: loop {
        assert!(
            start.elapsed() < Duration::from_secs(12),
            "Linux stream timed out. Live {live}, input sent {sent_input}, black {changed}, white {changed_pixels}, shape {shape:?}, cursor {trip:?}, visible {pointer_seen}, client drawing {}, withheld {}, latest {:?}",
            shared.client_draws_pointer(), shared.pointer.withheld(), shared.pointer.latest().1
        );
        for output in outputs {
            match output {
                ClientOutput::Send(packet) => {
                    socket.send(&packet).unwrap();
                }
                ClientOutput::Live { accept, .. } => {
                    if unreachable.is_some() {
                        assert_ne!(accept.host_caps & HOSTCAP_MEDIA_SIZE, 0);
                    }
                    if extended {
                        assert_eq!(accept.rights, RIGHT_SCREEN | RIGHT_CONTROLS);
                        let required =
                            HOSTCAP_KEYBOARD | HOSTCAP_AUDIO | HOSTCAP_DECK | HOSTCAP_POINTER;
                        assert_eq!(accept.host_caps & required, required);
                    } else {
                        assert_eq!(accept.rights, RIGHT_SCREEN);
                        // An older viewer still has the cursor in its video.
                        assert_ne!(accept.host_caps & HOSTCAP_POINTER, 0);
                        assert_eq!(
                            accept.host_caps
                                & (HOSTCAP_AUDIO
                                    | HOSTCAP_DECK
                                    | HOSTCAP_KEYBOARD
                                    | HOSTCAP_PEN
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
                } if inner_type == PacketType::Heartbeat as u8 && unreachable.is_some() => {
                    let ControlMessage::Heartbeat(beat) = control(inner_type, session_id, &body)
                    else {
                        unreachable!()
                    };
                    let sent = beat.frames_sent.unwrap();
                    if sent <= previous_sent {
                        continue;
                    }
                    let Some(size) = attempts.next() else {
                        continue;
                    };
                    previous_sent = sent;
                    for (kind, message) in [
                        (
                            PacketType::ReceiverReport,
                            ControlMessage::ReceiverReport(ReceiverReport::default()),
                        ),
                        (
                            PacketType::KeyframeRequest,
                            ControlMessage::KeyframeRequest(KeyframeRequest {
                                stream_epoch: 0,
                                last_complete_seq: 0,
                                reason: KeyframeReason::Startup,
                                max_media_dgram: size,
                            }),
                        ),
                    ] {
                        let encoded = encode_control(session_id, sent, &message);
                        let record = client
                            .seal(start.elapsed(), kind as u8, &encoded[CONTROL_HEADER_SIZE..])
                            .unwrap();
                        socket.send(&record).unwrap();
                    }
                }
                ClientOutput::Deliver {
                    session_id,
                    inner_type,
                    body,
                    ..
                } if inner_type == PacketType::PointerShape as u8 => {
                    assert!(extended, "no cursor packets for a legacy viewer");
                    let ControlMessage::PointerShape(part) = control(inner_type, session_id, &body)
                    else {
                        unreachable!()
                    };
                    if shape.is_none_or(|(id, _, _)| id != part.shape_id) {
                        shape = Some((part.shape_id, part.hot_x, part.hot_y));
                        pieces = vec![false; part.total_len as usize];
                    }
                    let start_at = part.offset as usize;
                    pieces[start_at..start_at + part.data.len()].fill(true);
                    if matches!(trip, CursorTrip::Returned) && pieces.iter().all(|got| *got) {
                        report_shape(&mut client, session_id, part.shape_id);
                    }
                }
                ClientOutput::Deliver {
                    session_id,
                    inner_type,
                    body,
                    ..
                } if inner_type == PacketType::PointerState as u8 => {
                    assert!(extended, "no pointer state for a legacy viewer");
                    let ControlMessage::PointerState(state) =
                        control(inner_type, session_id, &body)
                    else {
                        unreachable!()
                    };
                    if matches!(trip, CursorTrip::Waiting)
                        && shape.is_some_and(|(id, _, _)| id == state.shape_id)
                        && pieces.iter().all(|got| *got)
                    {
                        assert_eq!(state.flags & POINTER_VISIBLE, 0, "no report yet");
                        warp(100, 100);
                        trip = CursorTrip::Leaving;
                    }
                    if state.flags & POINTER_VISIBLE != 0 {
                        assert!(matches!(trip, CursorTrip::Returned));
                        let (id, hx, hy) = shape.expect("shape before position");
                        assert_eq!(id, state.shape_id);
                        assert!(pieces.iter().all(|got| *got));
                        assert_eq!(
                            (state.x + i32::from(hx), state.y + i32::from(hy)),
                            (959, 539)
                        );
                        pointer_seen = true;
                    } else if pointer_seen && changed_pixels {
                        pointer_left = true;
                    }
                }
                ClientOutput::Deliver {
                    session_id,
                    inner_type,
                    body,
                    ..
                } if inner_type == PacketType::Media as u8 => {
                    if unreachable.is_some() {
                        assert_eq!(attempts.len(), 0, "switched before trying smaller packets");
                    }
                    if extended && !sent_input {
                        let area = shared.capture_geometry.lock().expect("the screen is live");
                        assert_eq!(
                            (area.left, area.top, area.width, area.height),
                            (1280, 0, 960, 540)
                        );
                        paint("#000000");
                        sent_input = true;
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
                                // Same monotonic clock as the pings, so a slow
                                // first frame cannot age a fresh input event.
                                client_time_us: start.elapsed().as_micros() as u64,
                                tilt_x: 0,
                                tilt_y: 0,
                            });
                            let packet = encode_control(session_id, id, &control);
                            let sealed = client
                                .seal(
                                    start.elapsed(),
                                    PacketType::InputEvent as u8,
                                    &packet[CONTROL_HEADER_SIZE..],
                                )
                                .unwrap();
                            socket.send(&sealed).unwrap();
                        }
                    }
                    let packet = media_datagram(inner_type, session_id, &body).unwrap();
                    let (header, payload) = MediaHeader::decode(&packet).unwrap();
                    if first_media {
                        assert!(
                            header.is_keyframe,
                            "video must start with a keyframe on the reachable port"
                        );
                        first_media = false;
                    }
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
                        if matches!(trip, CursorTrip::WaitingForGray) && (105..=150).contains(&luma)
                        {
                            assert!(shared.pointer.withheld());
                            assert!(!shared.client_draws_pointer());
                            report_shape(&mut client, session_id, shape.unwrap().0);
                            trip = CursorTrip::Returned;
                            warp(2239, 539);
                            paint("#ffffff");
                            continue;
                        }
                        if changed && luma > 220 {
                            if let Some((c, i)) = &pointer {
                                if changed_pixels || !pointer_seen {
                                    continue;
                                }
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
                                // Moving to the main screen must hide the overlay.
                                changed_pixels = true;
                                warp(100, 100);
                                continue;
                            }
                            break 'receive;
                        }
                        if live && !changed && luma < 30 {
                            if !extended {
                                paint("#ffffff");
                            }
                            changed = true;
                        }
                    }
                }
                _ => {}
            }
        }
        if matches!(trip, CursorTrip::Leaving) && shared.pointer.withheld() {
            trip = CursorTrip::Hidden(Instant::now(), probe::turns(address.port()));
        }
        if let CursorTrip::Hidden(when, before) = trip {
            if changed && when.elapsed() >= Duration::from_millis(300) {
                let turns = probe::turns(address.port()) - before;
                let rate = turns as f64 / when.elapsed().as_secs_f64();
                eprintln!("Cursor off the shared screen, transport loop {rate:.0} turns/s");
                assert!(turns > 0, "no transport activity measured");
                assert!(
                    rate < 3000.0,
                    "busy transport while the cursor is off screen"
                );
                // Past the 100 ms repeat. This color has never appeared in
                // the stream, so an earlier buffered picture cannot pass.
                paint("#808080");
                trip = CursorTrip::WaitingForGray;
            }
        }
        if pointer_left {
            break 'receive;
        }
        let mut buffer = [0; 2048];
        // Behave like a real viewer while Xorg and the encoder start. A
        // client that goes silent during setup loses its session lease.
        if live && Instant::now() >= next_ping {
            let stamp = (start.elapsed().as_micros() as u64).to_le_bytes();
            let ping = client
                .seal(start.elapsed(), PacketType::Ping as u8, &stamp)
                .unwrap();
            socket.send(&ping).unwrap();
            next_ping = Instant::now() + Duration::from_millis(500);
        }
        outputs = match socket.recv(&mut buffer) {
            Ok(n) => client.handle_datagram(start.elapsed(), &buffer[..n], v3::wall_us()),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                Vec::new()
            }
            Err(error) => panic!("receiving the mirror: {error}"),
        };
        outputs.extend(client.poll(start.elapsed(), v3::wall_us()));
    }
    if let Some(old_port) = unreachable {
        old_port.set_nonblocking(true).unwrap();
        assert!(old_port.recv(&mut [0; 2048]).unwrap() > 0);
    }
    for output in client.disconnect(0) {
        if let ClientOutput::Send(packet) = output {
            socket.send(&packet).unwrap();
        }
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    while shared.client_connected()
        || shared.capture_geometry.lock().is_some()
        || (extended && x11rb::connect(None).unwrap().0.setup().roots[0].width_in_pixels != 1280)
    {
        assert!(
            Instant::now() < deadline,
            "screen lingered after the viewer left"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_idle();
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
            "keyboard release on disconnect"
        );
    }
    assert!(
        shared.running.load(std::sync::atomic::Ordering::SeqCst),
        "host still listening"
    );
    tx.send(SupervisorCommand::Shutdown).unwrap();
    host.join().unwrap();
    drop(shared);
    let reopened = SharedControl::new(address.port(), 5_000_000);
    v3::enable(&reopened);
    assert_eq!(v3::paired(&reopened).unwrap().unwrap().len(), 1);
}
