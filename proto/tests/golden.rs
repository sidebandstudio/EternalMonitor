//! Golden wire vectors shared with the iOS test suite.
//!
//! `testdata/v2_vectors.txt` holds one canonical datagram per line
//! (`name<space>hex`). This test asserts the Rust encoders reproduce those
//! bytes exactly and the parsers recover the canonical fields; the Swift
//! `WireProtocolGoldenTests` consume the very same file. Together they pin the
//! wire format byte-for-byte across both implementations.
//!
//! To regenerate after an intentional wire change:
//! `UPDATE_GOLDEN=1 cargo test -p eternal-wire --test golden` — then update the
//! Swift-side expected fields to match, deliberately, in the same commit.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use eternal_wire::v2::audio::AudioHeader;
use eternal_wire::v2::control::*;
use eternal_wire::v2::media::{MediaHeader, MEDIA_HEADER_SIZE};
use eternal_wire::v2::talk::{Talk, TalkPiece};
use eternal_wire::v2::{classify, Classified, PacketType};

fn vectors_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/v2_vectors.txt")
}

fn stream_config() -> StreamConfig {
    StreamConfig {
        stream_epoch: 3,
        width: 2560,
        height: 1440,
        fps: 60,
        codec: CODEC_H264,
        flags: 0,
        bitrate_bps: 15_000_000,
    }
}

/// The canonical vector set. Every control message type plus both media flag
/// states, with distinctive field values (no zero-heavy defaults that could
/// hide endianness or offset mistakes).
fn canonical_vectors() -> Vec<(&'static str, Vec<u8>)> {
    let mut vectors: Vec<(&'static str, Vec<u8>)> = Vec::new();

    let mut media_key = vec![0u8; MEDIA_HEADER_SIZE + 4];
    MediaHeader {
        session_id: 0xA1B2_C3D4,
        stream_epoch: 7,
        frame_seq: 12_345,
        frag_index: 2,
        frag_count: 9,
        is_keyframe: true,
        is_retransmit: false,
        capture_ts_us: 0x0000_0123_4567_89AB,
        payload_len: 4,
    }
    .encode_into(&mut media_key);
    media_key[MEDIA_HEADER_SIZE..].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    vectors.push(("media_keyframe", media_key));

    let mut media_delta = vec![0u8; MEDIA_HEADER_SIZE + 2];
    MediaHeader {
        session_id: 0xA1B2_C3D4,
        stream_epoch: 7,
        frame_seq: 12_346,
        frag_index: 0,
        frag_count: 1,
        is_keyframe: false,
        is_retransmit: false,
        capture_ts_us: 999_999,
        payload_len: 2,
    }
    .encode_into(&mut media_delta);
    media_delta[MEDIA_HEADER_SIZE..].copy_from_slice(&[0x41, 0x9A]);
    vectors.push(("media_delta", media_delta));
    let mut retransmit = vectors[0].1.clone();
    retransmit[4] |= eternal_wire::v2::media::MEDIA_FLAG_RETRANSMIT;
    vectors.push(("media_retransmit", retransmit));
    for (name, discontinuity) in [("audio_packet", false), ("audio_discontinuity", true)] {
        vectors.push((
            name,
            AudioHeader {
                session_id: 0xA1B2_C3D4,
                stream_epoch: 7,
                audio_seq: 12_345,
                capture_ts_us: 0x0000_0123_4567_89AB,
                discontinuity,
            }
            .encode(&[0xF8, 0xFF, 0xFE])
            .unwrap(),
        ));
    }

    for (name, status) in [
        ("hello_ack_unauthorized", HelloStatus::Unauthorized),
        ("hello_ack_rate_limited", HelloStatus::RateLimited),
        (
            "hello_ack_tablet_needs_input",
            HelloStatus::TabletNeedsInput,
        ),
    ] {
        vectors.push((
            name,
            encode_control(
                0,
                2,
                &ControlMessage::HelloAck(HelloAck {
                    status,
                    accepted_version: 2,
                    client_nonce: 0xDEAD_BEEF,
                    session_id: 0,
                    heartbeat_interval_ms: 1000,
                    report_interval_ms: 500,
                    liveness_timeout_ms: 3000,
                    stream_config: StreamConfig::default(),
                    host_name: "ALI-PC".into(),
                    auth_token: [0; 16],
                    host_caps: 0,
                    reason: String::new(),
                    more: 0,
                }),
            ),
        ));
    }

    for (name, kind, phase, keycode) in [
        ("input_key_down", 4, 0, 0x4f),
        ("input_text", 5, 0, 0xd83d),
        ("input_hover", 6, 1, 0),
    ] {
        vectors.push((
            name,
            encode_control(
                0x1234_5678,
                17,
                &ControlMessage::InputEvent(InputEvent {
                    input_ver: 1,
                    kind,
                    phase,
                    buttons: 0,
                    event_id: 42,
                    x_norm: 32768,
                    y_norm: 16384,
                    pressure_x1000: 0,
                    scroll_dx: 0,
                    scroll_dy: 0,
                    keycode,
                    modifiers: 2,
                    client_time_us: 123456789,
                    tilt_x: 0,
                    tilt_y: 0,
                }),
            ),
        ));
    }

    for (name, phase, buttons, pressure) in [
        ("input_pen_down", 0, 1, 750),
        ("input_pen_hover", 1, 0, 0),
        ("input_pen_cancel", 3, 1, 0),
    ] {
        vectors.push((
            name,
            encode_control(
                0x1234_5678,
                18,
                &ControlMessage::InputEvent(InputEvent {
                    input_ver: 2,
                    kind: 1,
                    phase,
                    buttons,
                    event_id: 43,
                    x_norm: 65535,
                    y_norm: 16384,
                    pressure_x1000: pressure,
                    scroll_dx: 0,
                    scroll_dy: 0,
                    keycode: 0,
                    modifiers: 0,
                    client_time_us: 123456789,
                    tilt_x: -37,
                    tilt_y: 62,
                }),
            ),
        ));
    }

    let control: Vec<(&'static str, u32, u32, ControlMessage)> = vec![
        (
            "hello2",
            0,
            1,
            ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: 0xDEAD_BEEF,
                listen_port: 9876,
                decoder_caps: CAP_DECODE_H264 | CAP_DECODE_HEVC,
                feature_caps: FEATURE_WANTS_INPUT,
                screen_px_w: 2420,
                screen_px_h: 1668,
                screen_pt_w: 1210,
                screen_pt_h: 834,
                refresh_hz: 120,
                device_name: "Ali's iPad Pro".to_string(),
                device_id: 0,
                preferred_fps: 0,
                auth_token: [0; 16],
                pairing_code: 0,
            }),
        ),
        (
            "hello_ack_ok",
            0,
            1,
            ControlMessage::HelloAck(HelloAck {
                status: HelloStatus::Ok,
                accepted_version: 2,
                client_nonce: 0xDEAD_BEEF,
                session_id: 0x1234_5678,
                heartbeat_interval_ms: 1000,
                report_interval_ms: 500,
                liveness_timeout_ms: 3000,
                stream_config: stream_config(),
                host_name: "ALI-PC".to_string(),
                auth_token: [0; 16],
                host_caps: 0,
                reason: String::new(),
                more: 0,
            }),
        ),
        (
            "hello_ack_busy",
            0,
            2,
            ControlMessage::HelloAck(HelloAck {
                status: HelloStatus::Busy,
                accepted_version: 2,
                client_nonce: 0xDEAD_BEEF,
                session_id: 0,
                heartbeat_interval_ms: 1000,
                report_interval_ms: 500,
                liveness_timeout_ms: 3000,
                stream_config: StreamConfig::default(),
                host_name: "ALI-PC".to_string(),
                auth_token: [0; 16],
                host_caps: 0,
                reason: String::new(),
                more: 0,
            }),
        ),
        (
            "heartbeat",
            0x1234_5678,
            42,
            ControlMessage::Heartbeat(Heartbeat {
                host_time_us: 987_654_321,
                stream_config: stream_config(),
                notice: NOTICE_NONE,
                frames_sent: None,
                host_caps: None,
                more: 0,
            }),
        ),
        (
            "heartbeat_pc_locked",
            0x1234_5678,
            42,
            ControlMessage::Heartbeat(Heartbeat {
                host_time_us: 987_654_321,
                stream_config: stream_config(),
                notice: NOTICE_PC_LOCKED,
                frames_sent: None,
                host_caps: None,
                more: 0,
            }),
        ),
        (
            "bye_background",
            0x1234_5678,
            43,
            ControlMessage::Bye(ByeReason::AppBackground),
        ),
        (
            "bye_host_sleeping",
            0x1234_5678,
            55,
            ControlMessage::Bye(ByeReason::HostSleeping),
        ),
        (
            "bye_host_powering_off",
            0x1234_5678,
            56,
            ControlMessage::Bye(ByeReason::HostPoweringOff),
        ),
        (
            "keyframe_request",
            0x1234_5678,
            44,
            ControlMessage::KeyframeRequest(KeyframeRequest {
                stream_epoch: 3,
                last_complete_seq: 4111,
                reason: KeyframeReason::GapLoss,
                max_media_dgram: 0,
            }),
        ),
        (
            "keyframe_request_media_size",
            0x1234_5678,
            51,
            ControlMessage::KeyframeRequest(KeyframeRequest {
                stream_epoch: 3,
                last_complete_seq: 0,
                reason: KeyframeReason::Startup,
                max_media_dgram: 1200,
            }),
        ),
        (
            "heartbeat_frames_sent",
            0x1234_5678,
            52,
            ControlMessage::Heartbeat(Heartbeat {
                host_time_us: 987_654_321,
                stream_config: stream_config(),
                notice: NOTICE_NONE,
                frames_sent: Some(1234),
                host_caps: None,
                more: 0,
            }),
        ),
        (
            "heartbeat_no_display_frames_sent",
            0x1234_5678,
            53,
            ControlMessage::Heartbeat(Heartbeat {
                host_time_us: 987_654_321,
                stream_config: stream_config(),
                notice: NOTICE_NO_DISPLAY,
                frames_sent: Some(77),
                host_caps: None,
                more: 0,
            }),
        ),
        (
            "heartbeat_live_host_caps",
            0x1234_5678,
            57,
            ControlMessage::Heartbeat(Heartbeat {
                host_time_us: 987_654_321,
                stream_config: stream_config(),
                notice: NOTICE_NONE,
                frames_sent: Some(1234),
                host_caps: Some(HOSTCAP_MAC | HOSTCAP_KEYBOARD),
                more: 0,
            }),
        ),
        (
            "receiver_report",
            0x1234_5678,
            45,
            ControlMessage::ReceiverReport(ReceiverReport {
                stream_epoch: 3,
                highest_seq: 5000,
                frames_complete: 4990,
                frames_dropped: 10,
                frags_received: 120_000,
                frags_lost: 250,
                jitter_us: 2100,
                decode_fps_x10: 599,
                assembler_depth: 1,
                decode_depth: 0,
                e2e_latency_ms_x10: 321,
                rtt_ms_x10: 28,
                ..Default::default()
            }),
        ),
        (
            "ping",
            0x1234_5678,
            46,
            ControlMessage::Ping(Ping {
                t1_us: 0x0102_0304_0506_0708,
            }),
        ),
        (
            "pong",
            0x1234_5678,
            46,
            ControlMessage::Pong(Pong {
                t1_us: 0x0102_0304_0506_0708,
                t2_us: 0x0102_0304_0506_0710,
                t3_us: 0x0102_0304_0506_0720,
            }),
        ),
        (
            "stream_config",
            0x1234_5678,
            47,
            ControlMessage::StreamConfig(stream_config()),
        ),
        (
            "input_touch_move",
            0x1234_5678,
            48,
            ControlMessage::InputEvent(InputEvent {
                input_ver: 1,
                kind: 0,
                phase: 1,
                buttons: 1,
                event_id: 77,
                x_norm: 32_768,
                y_norm: 16_384,
                pressure_x1000: 500,
                scroll_dx: -3,
                scroll_dy: 12,
                keycode: 0,
                modifiers: 0,
                client_time_us: 1_000_001,
                tilt_x: 0,
                tilt_y: 0,
            }),
        ),
    ];

    for (name, session_id, msg_seq, message) in control {
        vectors.push((name, encode_control(session_id, msg_seq, &message)));
    }
    vectors.push((
        "nack",
        encode_control(
            0x1234_5678,
            49,
            &ControlMessage::Nack(Nack {
                stream_epoch: 3,
                frame_seq: 5001,
                frag_count: 300,
                missing: vec![0, 17, 299],
            }),
        ),
    ));
    let (_, ControlMessage::ReceiverReport(mut report)) = parse_control(
        &vectors
            .iter()
            .find(|(name, _)| *name == "receiver_report")
            .unwrap()
            .1,
    )
    .unwrap() else {
        unreachable!()
    };
    report.frags_repaired = 1234;
    report.nacks_sent = 567;
    report.audio_packets_lost = 89;
    report.audio_buffer_ms = 60;
    vectors.push((
        "receiver_report_v030",
        encode_control(0x1234_5678, 50, &ControlMessage::ReceiverReport(report)),
    ));
    let (_, ControlMessage::HelloAck(mut ack)) = parse_control(
        &vectors
            .iter()
            .find(|(name, _)| *name == "hello_ack_ok")
            .unwrap()
            .1,
    )
    .unwrap() else {
        unreachable!()
    };
    ack.auth_token = std::array::from_fn(|index| index as u8 + 1);
    ack.host_caps = HOSTCAP_NACK;
    vectors.push((
        "hello_ack_paired",
        encode_control(0, 3, &ControlMessage::HelloAck(ack.clone())),
    ));
    ack.host_caps = HOSTCAP_NACK | HOSTCAP_CONTIGUOUS_FRAME_SEQ;
    vectors.push((
        "hello_ack_contiguous_seq",
        encode_control(0, 5, &ControlMessage::HelloAck(ack.clone())),
    ));
    let mut tablet_ack = ack.clone();
    tablet_ack.host_caps = HOSTCAP_TABLET | HOSTCAP_PEN;
    tablet_ack.stream_config = StreamConfig {
        stream_epoch: 3,
        width: 2560,
        height: 1440,
        ..Default::default()
    };
    vectors.push((
        "hello_ack_tablet",
        encode_control(0, 7, &ControlMessage::HelloAck(tablet_ack)),
    ));
    ack.host_caps = HOSTCAP_NACK | HOSTCAP_CONTIGUOUS_FRAME_SEQ | HOSTCAP_MEDIA_SIZE;
    vectors.push((
        "hello_ack_media_size",
        encode_control(0, 6, &ControlMessage::HelloAck(ack)),
    ));
    let (_, ControlMessage::Hello2(mut hello)) = parse_control(
        &vectors
            .iter()
            .find(|(name, _)| *name == "hello2")
            .unwrap()
            .1,
    )
    .unwrap() else {
        unreachable!()
    };
    hello.device_id = 0x0123_4567_89AB_CDEF;
    hello.preferred_fps = 120;
    hello.auth_token = std::array::from_fn(|index| index as u8 + 1);
    hello.pairing_code = 123_456;
    vectors.push((
        "hello2_v030",
        encode_control(0, 4, &ControlMessage::Hello2(hello.clone())),
    ));
    // 0.3.5: an iPad that asks for standby answers pads its HELLO2, so an
    // answer is never larger than the question.
    hello.feature_caps |= FEATURE_STANDBY_STATUS;
    let mut tablet = hello.clone();
    tablet.feature_caps |= FEATURE_TABLET;
    vectors.push((
        "hello2_tablet",
        encode_control(0, 7, &ControlMessage::Hello2(tablet)),
    ));
    vectors.push((
        "hello2_standby_padded",
        encode_control(0, 4, &ControlMessage::Hello2(hello)),
    ));
    let nonce = std::array::from_fn(|index| 0xA0 + index as u8);
    vectors.push((
        "identify",
        encode_control(
            0,
            1,
            &ControlMessage::Identify(Identify {
                version: IDENTIFY_VERSION,
                nonce,
                dev_id: None,
            }),
        ),
    ));
    vectors.push((
        "identify_v3",
        encode_control(
            0,
            1,
            &ControlMessage::Identify(Identify {
                version: IDENTIFY_VERSION,
                nonce,
                dev_id: Some(std::array::from_fn(|index| 0xB0 + index as u8)),
            }),
        ),
    ));
    // The proof for pairing token 01..10, port 9876 and two addresses: the
    // same known answer the host's pairing tests and the iPad's identity
    // tests check.
    vectors.push((
        "identity",
        encode_control(
            0,
            1,
            &ControlMessage::Identity(Identity {
                version: IDENTIFY_VERSION,
                nonce,
                port: 9876,
                addresses: IDENTITY_ADDRESSES.to_vec(),
                proof: IDENTITY_PROOF,
            }),
        ),
    ));
    // 0.3.5: answers while the PC isn't streaming, a Failed one with its
    // reason token appended.
    for (name, status, reason) in [
        ("hello_ack_stopped", HelloStatus::Stopped, ""),
        ("hello_ack_restarting", HelloStatus::Restarting, ""),
        (
            "hello_ack_failed",
            HelloStatus::Failed,
            FailedReason::DisplayChanging.token(),
        ),
    ] {
        vectors.push((
            name,
            encode_control(
                0,
                5,
                &ControlMessage::HelloAck(HelloAck {
                    status,
                    accepted_version: 2,
                    client_nonce: 0xDEAD_BEEF,
                    session_id: 0,
                    heartbeat_interval_ms: 1000,
                    report_interval_ms: 500,
                    liveness_timeout_ms: 3000,
                    stream_config: StreamConfig::default(),
                    host_name: "ALI-PC".into(),
                    auth_token: [0; 16],
                    host_caps: HOSTCAP_NACK,
                    reason: reason.into(),
                    more: 0,
                }),
            ),
        ));
    }
    // A refusal without the PC name and host caps, as a HELLO2 too small
    // for the whole answer gets: every iPad reads only its status.
    vectors.push((
        "hello_ack_busy_bare",
        encode_control(
            0,
            2,
            &ControlMessage::HelloAck(HelloAck {
                status: HelloStatus::Busy,
                accepted_version: 2,
                client_nonce: 0xDEAD_BEEF,
                session_id: 0,
                heartbeat_interval_ms: 1000,
                report_interval_ms: 500,
                liveness_timeout_ms: 3000,
                stream_config: StreamConfig::default(),
                host_name: String::new(),
                auth_token: [0; 16],
                host_caps: 0,
                reason: String::new(),
                more: 0,
            }),
        ),
    ));
    let (_, ControlMessage::Hello2(mut hello)) = parse_control(
        &vectors
            .iter()
            .find(|(name, _)| *name == "hello2_v030")
            .unwrap()
            .1,
    )
    .unwrap() else {
        unreachable!()
    };
    hello.feature_caps |= FEATURE_DRAWS_POINTER;
    vectors.push((
        "hello2_draws_pointer",
        encode_control(0, 6, &ControlMessage::Hello2(hello)),
    ));
    // A 3x2 image: opaque black, opaque white, two clear pixels the mask
    // after the image inverts, a half-covered pixel and opaque black.
    let image: Vec<u8> = [
        [0, 0, 0, 255],
        [255, 255, 255, 255],
        [0, 0, 0, 0],
        [0, 0, 0, 0],
        [0x10, 0x20, 0x30, 0x80],
        [0, 0, 0, 255],
    ]
    .concat();
    let mut shape = image.clone();
    shape.extend_from_slice(&[0b0010_0000, 0b1000_0000]);
    vectors.push((
        "pointer_shape",
        encode_control(
            0x1234_5678,
            51,
            &ControlMessage::PointerShape(PointerShapeChunk {
                shape_id: 0x0A0B_0C0D,
                source_type: 1,
                flags: POINTER_SHAPE_INVERT,
                width: 3,
                height: 2,
                hot_x: 1,
                hot_y: 1,
                total_len: shape.len() as u32,
                offset: 0,
                data: shape,
            }),
        ),
    ));
    vectors.push((
        "pointer_state",
        encode_control(
            0x1234_5678,
            52,
            &ControlMessage::PointerState(PointerState {
                flags: POINTER_VISIBLE,
                shape_id: 0x0A0B_0C0D,
                x: -5,
                y: 1_234,
                host_time_us: 0x0000_0123_4567_89AB,
            }),
        ),
    ));
    vectors.push((
        "pointer_hidden",
        encode_control(
            0x1234_5678,
            53,
            &ControlMessage::PointerState(PointerState {
                flags: 0,
                shape_id: 0x0A0B_0C0D,
                x: 3_000,
                y: 7,
                host_time_us: 0x0000_0123_4567_89AC,
            }),
        ),
    ));
    let (_, ControlMessage::ReceiverReport(mut report)) = parse_control(
        &vectors
            .iter()
            .find(|(name, _)| *name == "receiver_report_v030")
            .unwrap()
            .1,
    )
    .unwrap() else {
        unreachable!()
    };
    report.pointer_shape_id = 0x0A0B_0C0D;
    vectors.push((
        "receiver_report_pointer",
        encode_control(0x1234_5678, 54, &ControlMessage::ReceiverReport(report)),
    ));
    let (_, ControlMessage::HelloAck(mut ack)) = parse_control(
        &vectors
            .iter()
            .find(|(name, _)| *name == "hello_ack_contiguous_seq")
            .unwrap()
            .1,
    )
    .unwrap() else {
        unreachable!()
    };
    ack.host_caps |= HOSTCAP_POINTER;
    vectors.push((
        "hello_ack_pointer",
        encode_control(0, 7, &ControlMessage::HelloAck(ack)),
    ));
    vectors.push((
        "screen_ask",
        encode_control(
            0x1234_5678,
            55,
            &ControlMessage::ScreenAsk(ScreenAsk {
                wishes: vec![
                    Wish {
                        number: 0x0102_0304,
                        kind: SCREEN_MODE,
                        value: MODE_MIRROR,
                    },
                    Wish {
                        number: 0x0102_0305,
                        kind: SCREEN_SIDE,
                        value: SIDE_BELOW,
                    },
                    Wish {
                        number: 0x0102_0306,
                        kind: SCREEN_TURN,
                        value: TURN_UPRIGHT,
                    },
                    Wish {
                        number: 0x0102_0307,
                        kind: SCREEN_TEXT,
                        value: TEXT_BIGGER,
                    },
                    Wish {
                        number: 0x0102_0308,
                        kind: SCREEN_FIT,
                        value: FIT_FILL,
                    },
                ],
            }),
        ),
    ));
    vectors.push((
        "screen_state",
        encode_control(
            0x1234_5678,
            56,
            &ControlMessage::ScreenState(ScreenState {
                handled: 0x0102_0308,
                can: 1 << SCREEN_MODE | 1 << SCREEN_SIDE | 1 << SCREEN_TURN | 1 << SCREEN_TEXT,
                busy: 1 << SCREEN_SIDE,
                modes: 1 << MODE_SECOND_SCREEN | 1 << MODE_MIRROR | 1 << MODE_TABLET,
                mode: MODE_SECOND_SCREEN,
                side: SIDE_BELOW,
                turn: TURN_UPRIGHT,
                text: TEXT_BIGGER,
                fit: FIT_WHOLE_PICTURE,
                sound: SOUND_ONLY_HERE,
            }),
        ),
    ));
    for (name, piece) in [
        ("talk_got", None),
        ("talk_piece", Some((0x0B0C_0D0E, false, b"ab"))),
        ("talk_last_piece", Some((0x0B0C_0D0F, true, b"cd"))),
    ] {
        let talk = Talk {
            got: 0x0102_0304,
            piece: piece.map(|(number, last, data)| TalkPiece {
                number,
                last,
                data: data.to_vec(),
            }),
        };
        vectors.push((
            name,
            encode_control(0x1234_5678, 59, &ControlMessage::Talk(talk)),
        ));
    }
    vectors.push((
        "bye_host_disconnected",
        encode_control(
            0x1234_5678,
            58,
            &ControlMessage::Bye(ByeReason::HostDisconnected),
        ),
    ));
    let values: [(u8, &[u8]); 10] = [
        (DEVICE_TOUCH, &[DEVICE_ON]),
        (DEVICE_SCREEN_ON, &[DEVICE_OFF]),
        (DEVICE_DRAW_WITH, &[DRAW_FINGER]),
        (DEVICE_DRAWING_AREA, &[70]),
        (DEVICE_FRAME_RATE, &[60]),
        (DEVICE_LIVE_NUMBERS, &[DEVICE_ON]),
        (DEVICE_COMMAND_KEY, &[COMMAND_WINDOWS]),
        (DEVICE_DRAWING_MODE, &[DEVICE_OFF]),
        (DEVICE_NAME, "Küche 🎨".as_bytes()),
        (DEVICE_FINGERS, &[FINGERS_TOUCHSCREEN]),
    ];
    vectors.push((
        "device_ask",
        encode_control(
            0x1234_5678,
            59,
            &ControlMessage::DeviceAsk(DeviceAsk {
                version: DEVICE_SETTINGS_VERSION,
                wishes: (0x0102_0304..)
                    .zip(values)
                    .map(|(number, (kind, value))| DeviceWish {
                        number,
                        revision: 0x0A0B_0C0D,
                        kind,
                        value: value.to_vec(),
                    })
                    .collect(),
            }),
        ),
    ));
    vectors.push((
        "device_state",
        encode_control(
            0x1234_5678,
            60,
            &ControlMessage::DeviceState(DeviceState {
                version: DEVICE_SETTINGS_VERSION,
                flags: DEVICE_ALLOWS | DEVICE_SENDS_INPUT,
                preferred_fps: 60,
                handled: 0x0102_030C,
                revision: 0x0A0B_0C0E,
                settings: values
                    .map(|(kind, value)| DeviceSetting {
                        kind,
                        can: kind != DEVICE_TOUCH,
                        value: value.to_vec(),
                    })
                    .to_vec(),
            }),
        ),
    ));
    for (name, wish) in [
        ("call_quiet", CallWish::Quiet),
        ("call_connect", CallWish::Connect),
        ("call_waiting", CallWish::Waiting),
    ] {
        vectors.push((name, encode_control(0, 57, &ControlMessage::Call(wish))));
    }
    vectors.push((
        "offer",
        encode_control(
            0,
            1,
            &ControlMessage::Offer(Offer {
                with_token: true,
                client_nonce: 0xA1B2_C3D4,
                host_id: std::array::from_fn(|i| 0x30 + i as u8),
                nonce_r: std::array::from_fn(|i| 0x50 + i as u8),
                secret: std::array::from_fn(|i| 0x80 + i as u8),
                host_version: "0.4.0".into(),
            }),
        ),
    ));
    // 0.4: what the PC can do beyond its host caps, after what an answer and
    // a heartbeat had before.
    let answer = |more| {
        encode_control(
            0,
            6,
            &ControlMessage::HelloAck(HelloAck {
                status: HelloStatus::Ok,
                accepted_version: 2,
                client_nonce: 0xDEAD_BEEF,
                session_id: 0x1234_5678,
                heartbeat_interval_ms: 1000,
                report_interval_ms: 500,
                liveness_timeout_ms: 3000,
                stream_config: stream_config(),
                host_name: "ALI-PC".into(),
                auth_token: std::array::from_fn(|i| 0x90 + i as u8),
                host_caps: HOSTCAP_NACK | HOSTCAP_DEVICE_SETTINGS,
                reason: String::new(),
                more,
            }),
        )
    };
    let heartbeat = |more| {
        encode_control(
            0x1234_5678,
            62,
            &ControlMessage::Heartbeat(Heartbeat {
                host_time_us: 987_654_321,
                stream_config: stream_config(),
                notice: NOTICE_NONE,
                frames_sent: Some(1234),
                host_caps: Some(HOSTCAP_KEYBOARD | HOSTCAP_DEVICE_SETTINGS),
                more,
            }),
        )
    };
    vectors.push(("hello_ack_caps", answer(0)));
    for (ack, live, more) in [
        ("hello_ack_more", "heartbeat_more", 0x0102_0304),
        ("hello_ack_touch", "heartbeat_touch", MORE_TOUCH),
        (
            "hello_ack_pencil_hold",
            "heartbeat_pencil_hold",
            MORE_PENCIL_HOLD,
        ),
        ("hello_ack_linux", "heartbeat_linux", MORE_LINUX),
        (
            "hello_ack_all_three",
            "heartbeat_all_three",
            MORE_TOUCH | MORE_PENCIL_HOLD | MORE_LINUX,
        ),
    ] {
        vectors.push((ack, answer(more)));
        vectors.push((live, heartbeat(more)));
    }
    for (name, fingers) in [
        (
            "fingers",
            vec![
                (0xFE, FingerPhase::Down, 0x0123, 0x4567, 0x0089),
                (0xFF, FingerPhase::Lifted, 0xFFFF, 0, 0x00AB),
                (0x00, FingerPhase::Cancelled, 0, 0xFFFF, 0),
            ],
        ),
        ("fingers_none", vec![]),
    ] {
        let fingers = Fingers {
            number: 0x0102_0304,
            client_time_us: 0x1122_3344_5566_7788,
            fingers: fingers
                .into_iter()
                .map(|(contact, phase, x_norm, y_norm, radius)| Finger {
                    contact,
                    phase,
                    x_norm,
                    y_norm,
                    radius,
                })
                .collect(),
        };
        vectors.push((
            name,
            encode_control(0x1234_5678, 61, &ControlMessage::Fingers(fingers)),
        ));
    }
    vectors.push((
        "computer",
        encode_control(
            0x1234_5678,
            59,
            &ControlMessage::Computer(Computer {
                kind: COMPUTER_WINDOWS,
                name: "Main PC \u{1F5A5}\u{FE0F}".to_string(),
            }),
        ),
    ));
    vectors
}

const IDENTITY_ADDRESSES: [[u8; 4]; 2] = [[192, 0, 2, 10], [198, 51, 100, 10]];
const IDENTITY_PROOF: [u8; 32] = [
    0x18, 0xfb, 0x81, 0xd7, 0x6b, 0xbb, 0x96, 0xe9, 0x11, 0x01, 0x11, 0x97, 0x75, 0xad, 0x97, 0x66,
    0xb0, 0xc3, 0x32, 0xb2, 0xc4, 0x94, 0x41, 0xe6, 0xf0, 0x7e, 0xc3, 0x3b, 0xe1, 0xc6, 0xd9, 0x4e,
];

fn render(vectors: &[(&'static str, Vec<u8>)]) -> String {
    let mut out = String::new();
    out.push_str(
        "# EternalMonitor wire protocol v2 golden vectors.\n\
         # One canonical datagram per line: `name<space>lowercase-hex`.\n\
         # Consumed byte-for-byte by BOTH `cargo test -p eternal-wire --test golden`\n\
         # and the iOS `WireProtocolGoldenTests`. Regenerate only on a deliberate\n\
         # wire change: UPDATE_GOLDEN=1 cargo test -p eternal-wire --test golden\n",
    );
    for (name, bytes) in vectors {
        let mut hex = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            let _ = write!(hex, "{byte:02x}");
        }
        let _ = writeln!(out, "{name} {hex}");
    }
    out
}

fn parse_file(text: &str) -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, hex) = line.split_once(' ').expect("name<space>hex");
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("valid hex"))
            .collect();
        map.insert(name.to_string(), bytes);
    }
    map
}

#[test]
fn golden_vectors_match_disk() {
    let vectors = canonical_vectors();
    let rendered = render(&vectors);

    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(vectors_path().parent().unwrap()).unwrap();
        std::fs::write(vectors_path(), &rendered).unwrap();
        return;
    }

    let on_disk = std::fs::read_to_string(vectors_path())
        .expect("testdata/v2_vectors.txt missing — run with UPDATE_GOLDEN=1 to create");
    let disk = parse_file(&on_disk);

    assert_eq!(
        disk.len(),
        vectors.len(),
        "vector count mismatch between code and testdata"
    );
    for (name, bytes) in &vectors {
        let expected = disk
            .get(*name)
            .unwrap_or_else(|| panic!("vector {name} missing from testdata"));
        assert_eq!(
            expected, bytes,
            "encoder output for {name} diverged from the golden file"
        );
    }
}

#[test]
fn golden_vectors_parse_back_to_canonical_fields() {
    for (name, bytes) in canonical_vectors() {
        match classify(&bytes) {
            Classified::Media { .. } => {
                let (header, payload) =
                    MediaHeader::decode(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(header.session_id, 0xA1B2_C3D4);
                assert_eq!(header.stream_epoch, 7);
                assert!(!payload.is_empty());
            }
            Classified::Control(_) => {
                let (header, message) =
                    parse_control(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
                // Round-trip: re-encoding the parsed message must be identical.
                let re = encode_control(header.session_id, header.msg_seq, &message);
                assert_eq!(re, bytes, "{name} re-encode mismatch");
            }
            Classified::Audio { .. } => {
                let (header, payload) = AudioHeader::decode(&bytes).unwrap();
                assert_eq!(header.session_id, 0xA1B2_C3D4);
                assert_eq!(header.stream_epoch, 7);
                assert_eq!(header.audio_seq, 12_345);
                assert_eq!(header.capture_ts_us, 0x0000_0123_4567_89AB);
                assert_eq!(header.discontinuity, name == "audio_discontinuity");
                assert_eq!(header.encode(payload).unwrap(), bytes);
            }
            other => panic!("{name} classified as {other:?}"),
        }
    }
}

#[test]
fn every_golden_vector_truncation_is_rejected() {
    for (name, bytes) in canonical_vectors() {
        for len in 0..bytes.len() {
            let slice = &bytes[..len];
            let ok = match classify(&bytes) {
                Classified::Media { .. } => MediaHeader::decode(slice).is_ok(),
                Classified::Audio { .. } => AudioHeader::decode(slice).is_ok(),
                _ => parse_control(slice).is_ok(),
            };
            assert!(!ok, "{name} truncated to {len} bytes must not parse");
        }
    }
}

#[test]
fn packet_type_registry_is_stable() {
    // These numbers are wire constants. If this test fails you are breaking
    // protocol compatibility — do that only with a version bump.
    assert_eq!(PacketType::Media as u8, 0x01);
    assert_eq!(PacketType::Audio as u8, 0x03);
    assert_eq!(PacketType::Hello2 as u8, 0x10);
    assert_eq!(PacketType::HelloAck as u8, 0x11);
    assert_eq!(PacketType::Heartbeat as u8, 0x12);
    assert_eq!(PacketType::Bye as u8, 0x13);
    assert_eq!(PacketType::KeyframeRequest as u8, 0x14);
    assert_eq!(PacketType::ReceiverReport as u8, 0x15);
    assert_eq!(PacketType::Ping as u8, 0x16);
    assert_eq!(PacketType::Pong as u8, 0x17);
    assert_eq!(PacketType::StreamConfig as u8, 0x18);
    assert_eq!(PacketType::Nack as u8, 0x19);
    assert_eq!(PacketType::PointerShape as u8, 0x1C);
    assert_eq!(PacketType::PointerState as u8, 0x1D);
    assert_eq!(PacketType::ScreenAsk as u8, 0x1E);
    assert_eq!(PacketType::ScreenState as u8, 0x1F);
    assert_eq!(PacketType::Call as u8, 0x21);
    assert_eq!(PacketType::Offer as u8, 0x26);
    assert_eq!(PacketType::DeviceAsk as u8, 0x22);
    assert_eq!(PacketType::DeviceState as u8, 0x23);
    assert_eq!(PacketType::Talk as u8, 0x24);
    assert_eq!(PacketType::Computer as u8, 0x25);
    assert_eq!(PacketType::InputEvent as u8, 0x20);
    assert_eq!(PacketType::Identify as u8, 0x1A);
    assert_eq!(PacketType::Identity as u8, 0x1B);
}

/// The request is as long as the answer, so answering never sends more
/// bytes than arrived; a request cut short of its reserved bytes is refused.
#[test]
fn identify_request_is_as_long_as_its_answer() {
    let vectors: BTreeMap<_, _> = canonical_vectors().into_iter().collect();
    assert_eq!(vectors["identify"].len(), vectors["identity"].len());
    assert_eq!(vectors["identify"].len(), 16 + IDENTIFY_BODY_SIZE);
    match parse_control(&vectors["identity"]).unwrap().1 {
        ControlMessage::Identity(identity) => {
            assert_eq!(identity.proof, IDENTITY_PROOF);
            assert_eq!(identity.port, 9876);
            assert_eq!(identity.addresses, IDENTITY_ADDRESSES);
        }
        other => panic!("{other:?}"),
    }
    // Five addresses don't fit: the answer is refused, never longer.
    let mut five = vectors["identity"].clone();
    five[16 + 1 + 16 + 2] = 5;
    assert!(parse_control(&five).is_err());
    // Only the addresses counted are read and signed.
    let mut one = vectors["identity"].clone();
    one[16 + 1 + 16 + 2] = 1;
    match parse_control(&one).unwrap().1 {
        ControlMessage::Identity(identity) => {
            assert_eq!(identity.addresses, [IDENTITY_ADDRESSES[0]])
        }
        other => panic!("{other:?}"),
    }
    assert_ne!(
        identity_message(&[0xA0; 16], 9876, &IDENTITY_ADDRESSES),
        identity_message(&[0xA0; 16], 9876, &IDENTITY_ADDRESSES[..1])
    );
}

#[test]
fn deck_numbers_are_stable() {
    assert_eq!([FEATURE_DECK, FEATURE_ONLY_DECK], [0x1000, 0x2000]);
    assert_eq!(HOSTCAP_DECK, 0x4000);
    assert_eq!(eternal_wire::v2::talk::TALK_PIECE_MAX, 1354);
}

/// The screen controls' bits and numbers: the device sends and shows them.
#[test]
fn screen_control_numbers_are_stable() {
    assert_eq!(FEATURE_SCREEN_CONTROLS, 0x0400);
    assert_eq!(HOSTCAP_SCREEN_CONTROLS, 0x0800);
    assert_eq!(
        [
            SCREEN_MODE,
            SCREEN_SIDE,
            SCREEN_TURN,
            SCREEN_TEXT,
            SCREEN_FIT,
            SCREEN_TOUR,
            SCREEN_SOUND
        ],
        [1, 2, 3, 4, 5, 6, 7]
    );
    assert_eq!([MODE_SECOND_SCREEN, MODE_MIRROR, MODE_TABLET], [1, 2, 3]);
    assert_eq!(
        [SIDE_LEFT, SIDE_RIGHT, SIDE_ABOVE, SIDE_BELOW, SIDE_BETWEEN],
        [1, 2, 3, 4, 5]
    );
    assert_eq!([TURN_SIDEWAYS, TURN_UPRIGHT], [1, 2]);
    assert_eq!([TEXT_MORE_ROOM, TEXT_NORMAL, TEXT_BIGGER], [1, 2, 3]);
    assert_eq!([FIT_WHOLE_PICTURE, FIT_FILL], [1, 2]);
    assert_eq!([TOUR_ON, TOUR_DONE, TOUR_BROKEN_OFF], [1, 2, 3]);
    assert_eq!(
        [SOUND_NOT_HERE, SOUND_HERE, SOUND_ONLY_HERE, SOUND_ON_BOTH],
        [1, 2, 3, 4]
    );
}

/// The pointer bits, and the fields their vectors carry.
#[test]
fn pointer_vectors_round_trip_with_their_capabilities() {
    let vectors: BTreeMap<_, _> = canonical_vectors().into_iter().collect();
    assert_eq!(FEATURE_DRAWS_POINTER, 0x0020);
    assert_eq!(HOSTCAP_POINTER, 0x0040);
    let ControlMessage::Hello2(hello) = parse_control(&vectors["hello2_draws_pointer"]).unwrap().1
    else {
        panic!()
    };
    assert_ne!(hello.feature_caps & FEATURE_DRAWS_POINTER, 0);
    let ControlMessage::HelloAck(ack) = parse_control(&vectors["hello_ack_pointer"]).unwrap().1
    else {
        panic!()
    };
    assert_ne!(ack.host_caps & HOSTCAP_POINTER, 0);
    let ControlMessage::PointerShape(shape) = parse_control(&vectors["pointer_shape"]).unwrap().1
    else {
        panic!()
    };
    assert_eq!((shape.width, shape.height, shape.total_len), (3, 2, 26));
    let ControlMessage::PointerState(state) = parse_control(&vectors["pointer_state"]).unwrap().1
    else {
        panic!()
    };
    assert_eq!(
        (state.x, state.y, state.flags),
        (-5, 1_234, POINTER_VISIBLE)
    );
    let ControlMessage::ReceiverReport(report) = parse_control(&vectors["receiver_report_pointer"])
        .unwrap()
        .1
    else {
        panic!()
    };
    assert_eq!(report.pointer_shape_id, 0x0A0B_0C0D);
    assert_eq!(report.frags_repaired, 1234);
}

/// A host that numbers frames contiguously says so in HELLO_ACK; one that
/// does not leaves the bit clear, so an iPad reads its numbers as before.
#[test]
fn contiguous_frame_seq_capability_round_trips() {
    let vectors: BTreeMap<_, _> = canonical_vectors().into_iter().collect();
    let caps = |name: &str| match parse_control(&vectors[name]).unwrap().1 {
        ControlMessage::HelloAck(ack) => ack.host_caps,
        other => panic!("{name}: {other:?}"),
    };
    assert_eq!(
        caps("hello_ack_contiguous_seq"),
        HOSTCAP_NACK | HOSTCAP_CONTIGUOUS_FRAME_SEQ
    );
    assert_eq!(caps("hello_ack_paired") & HOSTCAP_CONTIGUOUS_FRAME_SEQ, 0);
    assert_eq!(HOSTCAP_CONTIGUOUS_FRAME_SEQ, 0x0020);
}

/// A host that takes smaller media datagrams says so; the request and the
/// heartbeat count are appended to the bodies earlier versions read.
#[test]
fn media_size_vectors_round_trip_and_extend_the_old_bodies() {
    let vectors: BTreeMap<_, _> = canonical_vectors().into_iter().collect();
    let message = |name: &str| parse_control(&vectors[name]).unwrap().1;
    let ControlMessage::HelloAck(ack) = message("hello_ack_media_size") else {
        panic!("hello_ack_media_size")
    };
    assert_eq!(
        ack.host_caps,
        HOSTCAP_NACK | HOSTCAP_CONTIGUOUS_FRAME_SEQ | HOSTCAP_MEDIA_SIZE
    );
    assert_eq!(HOSTCAP_MEDIA_SIZE, 0x0080);
    assert_eq!(HOSTCAP_KEYFRAME_PER_LOSS, 0x0100);
    assert_eq!(FEATURE_MEDIA_SIZE, 0x0040);
    assert_eq!(MIN_MEDIA_DGRAM, 576);

    let ControlMessage::KeyframeRequest(request) = message("keyframe_request_media_size") else {
        panic!("keyframe_request_media_size")
    };
    assert_eq!(request.max_media_dgram, 1200);
    assert_eq!(request.reason, KeyframeReason::Startup);
    let sized = &vectors["keyframe_request_media_size"];
    let plain = &vectors["keyframe_request"];
    assert_eq!(sized.len(), plain.len() + 2);

    let ControlMessage::Heartbeat(heartbeat) = message("heartbeat_frames_sent") else {
        panic!("heartbeat_frames_sent")
    };
    assert_eq!(heartbeat.frames_sent, Some(1234));
    assert_eq!(heartbeat.notice, NOTICE_NONE);
    let counted = &vectors["heartbeat_frames_sent"];
    let plain = &vectors["heartbeat"];
    assert_eq!(counted.len(), plain.len() + 5);
    // Past the msg_seq, the old heartbeat is a prefix of the new one.
    assert_eq!(counted[16..plain.len()], plain[16..]);

    // A notice and the count together: the notice byte, then the count.
    let ControlMessage::Heartbeat(both) = message("heartbeat_no_display_frames_sent") else {
        panic!("heartbeat_no_display_frames_sent")
    };
    assert_eq!(both.notice, NOTICE_NO_DISPLAY);
    assert_eq!(both.frames_sent, Some(77));
    let bytes = &vectors["heartbeat_no_display_frames_sent"];
    assert_eq!(&bytes[plain.len()..], &[NOTICE_NO_DISPLAY, 77, 0, 0, 0]);
}
