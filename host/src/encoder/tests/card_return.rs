use super::*;
use crate::encoder::recovery::CardRecovery;
use ffmpeg_next::format::Pixel;
use std::sync::Arc;

fn session() -> EncoderState {
    let mut state = EncoderState::new(
        a_publisher(),
        "libx264",
        64,
        64,
        8_000_000,
        60,
        &mut EncoderInput::Yuv420,
        Opening::First,
        &mut || {},
    )
    .unwrap();
    state.opened_encoder = "h264_amf".into();
    state
}

fn failed_session() -> EncoderState {
    let mut state = session();
    state.encoder.send_eof().unwrap();
    state
}

#[test]
fn a_returning_card_takes_over_from_the_processor_with_a_picture() {
    ffmpeg_next::init().unwrap();
    let lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
    let mut attempts = 0;
    let mut on_cpu = false;
    let mut during_open = 0;
    let mut back = false;
    let resume = parking_lot::Mutex::new(None::<std::sync::mpsc::Sender<()>>);
    let named = stream_to(
        |mut nals, _| {
            while let Some(nal) = nals.blocking_recv() {
                let mut release = resume.lock();
                if release.is_some() {
                    assert!(PIPELINE_STATS.lock().using_software_fallback);
                    during_open += 1;
                    if during_open == 3 {
                        release.take().unwrap().send(()).unwrap();
                    }
                } else if during_open > 0 && nal.is_keyframe {
                    let mut decoder = ffmpeg_next::codec::Context::new_with_codec(
                        ffmpeg_next::decoder::find(ffmpeg_next::codec::Id::H264).unwrap(),
                    )
                    .decoder()
                    .video()
                    .unwrap();
                    decoder
                        .send_packet(&ffmpeg_next::Packet::copy(&nal.data))
                        .unwrap();
                    let mut decoded = ffmpeg_next::frame::Video::empty();
                    decoder.receive_frame(&mut decoded).unwrap();
                    back = decoded.width() == 64;
                }
            }
        },
        || (64, 64),
        GpuInfo {
            encoder_name: "mpeg4".into(),
            ..GpuInfo::software_fallback()
        },
        |shared| {
            crate::transport::test_hevc_session(shared);
            shared.hevc_enabled.store(false, Ordering::SeqCst);
        },
        |name| {
            if name == "libx264" {
                return None;
            }
            attempts += 1;
            if attempts == 1 {
                return Some(Ok(failed_session()));
            }
            let (release, open) =
                parked_background_open(lanes, name, Pixel::YUV420P, real_yuv_encoder);
            *resume.lock() = Some(release);
            Some(Err(still_opening(name, open)))
        },
        |encoder| {
            on_cpu |= encoder == "libx264";
            on_cpu && encoder == "mpeg4"
        },
    );
    assert_eq!(attempts, 2);
    assert_eq!(during_open, 3);
    assert!(back);
    assert!(named.contains(&("libx264".to_string(), true)));
    assert_eq!(named.last(), Some(&("mpeg4".to_string(), false)));
}

fn reopen() -> Reopening {
    Reopening {
        encoder: "h264_amf".into(),
        current: "libx264".into(),
        from: 8_000_000,
        bitrate: 8_000_000,
        fps: 60,
        reason: "recovery",
        first: false,
        keyframe: false,
        in_background: true,
    }
}

fn capture() -> RawFrame {
    RawFrame {
        width: 64,
        height: 64,
        ..raw(1, &Arc::new(crate::capture::frame_buffer(64 * 64 * 4)))
    }
}

#[test]
fn refusals_and_failed_first_pictures_share_three_tries() {
    ffmpeg_next::init().unwrap();
    let mut card = CardRecovery::default();
    let mut at = Instant::now();
    card.failed(at);
    let frame = capture();
    for (i, delay) in [10, 30, 90].into_iter().enumerate() {
        at += Duration::from_secs(delay);
        let name = "h264_amf";
        assert!(!card.due(at - Duration::from_millis(1), name, true, &mut None, true));
        assert!(!card.due(at, name, true, &mut None, false));
        assert!(card.due(at, name, true, &mut None, true));
        card.starting(name);
        let opened = if i == 1 {
            Err("refused".into())
        } else {
            Ok(failed_session())
        };
        assert!(card.picture(Some((opened, reopen())), &frame, at).is_none());
        assert!(card.waiting());
    }
    assert!(!card.due(
        at + Duration::from_secs(3600),
        "h264_amf",
        true,
        &mut None,
        true
    ));
}

#[test]
fn a_returning_amd_card_tries_both_modes_before_a_try_counts() {
    ffmpeg_next::init().unwrap();
    let mut card = CardRecovery::default();
    let mut at = Instant::now();
    card.failed(at);
    at += Duration::from_secs(10);
    let name = "h264_amf";
    assert!(card.due(at, name, true, &mut None, true));
    card.starting(name);
    let mut fast = failed_session();
    fast.amf_wait = Some(amf::OutputWait::for_test());
    let frame = capture();
    assert!(card
        .picture(Some((Ok(fast), reopen())), &frame, at)
        .is_none());
    // The usual settings are due at once, and count as the first try.
    assert!(card.due(at, name, true, &mut None, true));
    card.starting(name);
    assert!(card
        .picture(Some((Ok(failed_session()), reopen())), &frame, at)
        .is_none());
    at += Duration::from_secs(30);
    assert!(!card.due(at - Duration::from_millis(1), name, true, &mut None, true));
    assert!(card.due(at, name, true, &mut None, true));
    card.starting(name);
    assert!(card
        .picture(Some((Ok(session()), reopen())), &frame, at)
        .is_some());
    assert!(!card.waiting());
}

#[test]
fn a_card_that_fails_again_soon_stays_off() {
    ffmpeg_next::init().unwrap();
    for (seconds, retry) in [(1, false), (60, true)] {
        let mut card = CardRecovery::default();
        let mut at = Instant::now();
        card.failed(at);
        at += Duration::from_secs(10);
        assert!(card.due(at, "h264_amf", true, &mut None, true));
        card.starting("h264_amf");
        let (state, _) = card
            .picture(Some((Ok(session()), reopen())), &capture(), at)
            .unwrap();
        assert!(state.unwrap().packet.is_key());
        assert!(!card.waiting());
        at += Duration::from_secs(seconds);
        card.failed(at);
        assert_eq!(
            card.due(
                at + Duration::from_secs(3600),
                "h264_amf",
                true,
                &mut None,
                true
            ),
            retry
        );
    }
}

#[test]
fn a_resize_stop_or_codec_change_cannot_adopt_the_old_open() {
    ffmpeg_next::init().unwrap();
    let lanes = Box::leak(Box::new(crate::stall::Lanes::new()));
    for (streaming, preferred) in [(false, "hevc_amf"), (true, "h264_amf"), (true, "hevc_amf")] {
        let mut card = CardRecovery::default();
        let at = Instant::now();
        card.failed(at);
        let now = at + Duration::from_secs(10);
        assert!(card.due(now, "hevc_amf", true, &mut None, true));
        card.starting("hevc_amf");
        let (release, open) =
            parked_background_open(lanes, "hevc_amf", Pixel::YUV420P, real_yuv_encoder);
        let mut behind = Some(Behind::first(open, 8_000_000));
        assert!(!card.due(now, preferred, streaming, &mut behind, false));
        if streaming && preferred == "hevc_amf" {
            // Stop releases the pending call without joining a blocked driver.
            assert!(behind.is_some());
            drop(behind);
        } else {
            assert!(behind.is_none());
        }
        assert!(card.waiting());
        release.send(()).unwrap();
        wait_for_clear_lane(lanes);
    }
}

#[test]
fn a_forced_hevc_encoder_that_refuses_a_resize_gives_way_to_h264() {
    ffmpeg_next::init().unwrap();
    let Some(codec) = ["libx265", "hevc_nvenc", "hevc_amf", "hevc_videotoolbox"]
        .into_iter()
        .find(|name| ffmpeg_next::encoder::find_by_name(name).is_some())
    else {
        eprintln!("no HEVC encoder in this FFmpeg build");
        return;
    };
    let resized = std::sync::atomic::AtomicBool::new(false);
    let mut expected = vec![codec, codec];
    if codec == "hevc_nvenc" {
        expected.push(codec); // Retry once after releasing the old session.
    }
    expected.push("libx264");
    let mut tried = Vec::new();
    stream_size_until(
        || {
            if resized.load(Ordering::SeqCst) {
                (96, 64)
            } else {
                (64, 64)
            }
        },
        GpuInfo::software_fallback(),
        |shared| *shared.encoder_override.lock() = Some(codec.into()),
        |name| {
            tried.push(name.to_string());
            // Bound the loop even if no more captures are consumed.
            assert!(tried.len() <= expected.len());
            (name == codec && tried.len() > 1).then(|| Err("size refused".into()))
        },
        |encoder| {
            if encoder == codec {
                resized.store(true, Ordering::SeqCst);
            }
            encoder == "libx264"
        },
    );
    assert_eq!(tried, expected);
}

#[test]
fn an_amf_error_after_the_opening_picture_uses_normal_card_recovery() {
    ffmpeg_next::init().unwrap();
    let mut tried = Vec::new();
    stream_until(
        GpuInfo {
            encoder_name: "mpeg4".into(),
            ..GpuInfo::software_fallback()
        },
        false,
        |name| {
            tried.push(name.to_owned());
            if name == "libx264" {
                return None;
            }
            let mut state = failed_session();
            state.frames_submitted = 1;
            if tried.len() == 1 {
                state.amf_wait = Some(amf::OutputWait::for_test());
            }
            Some(Ok(state))
        },
        |encoder| encoder == "libx264",
    );
    assert_eq!(tried, ["mpeg4", "libx264"]);
}

#[test]
fn a_refused_picture_is_sent_again_or_requested_from_capture() {
    let _alone = crate::supervisor::ENCODE_LOOP_TEST.lock();
    let _audio = crate::audio::STATS_TEST_LOCK.lock();
    ffmpeg_next::init().unwrap();
    for (card, wait) in [("h264_amf", false), ("h264_amf", true), ("h264_qsv", false)] {
        let shared = SharedControl::new(0, 8_000_000);
        shared.running.store(true, Ordering::SeqCst);
        let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        let previous = PIPELINE_STATS.lock().clone();
        PIPELINE_STATS.lock().mark_pipeline_started();
        let (producer, consumer) = crate::capture::frame_slot();
        let (tx, mut rx) = mpsc::channel(NAL_CHANNEL_CAPACITY);
        let gpu = GpuInfo {
            encoder_name: "mpeg4".into(),
            ..GpuInfo::software_fallback()
        };
        producer.publish(capture());
        producer.close();
        let mut tried = Vec::new();
        let result = run_encode_loop(
            consumer,
            tx,
            shared.clone(),
            gpu,
            generation,
            |name, w, h, b, f, _, how, progress| {
                tried.push(name.to_owned());
                if name == "mpeg4" {
                    let mut failed = failed_session();
                    failed.opened_encoder = card.into();
                    if wait && tried.len() == 1 {
                        failed.amf_wait = Some(amf::OutputWait::for_test());
                    }
                    return Ok(failed);
                }
                EncoderState::new(
                    a_publisher(),
                    name,
                    w,
                    h,
                    b,
                    f,
                    &mut EncoderInput::Yuv420,
                    how,
                    progress,
                )
            },
        );
        *PIPELINE_STATS.lock() = previous;
        result.unwrap();
        if card == "h264_amf" {
            if wait {
                // Both AMF modes refused the same opening picture.
                assert_eq!(tried, ["mpeg4", "mpeg4", "libx264"]);
            } else {
                assert_eq!(tried, ["mpeg4", "libx264"]);
            }
            let frame = rx.blocking_recv().unwrap();
            assert!(frame.is_keyframe);
            assert_eq!(frame.sequence, 1);
        } else {
            // Quick Sync has already returned the buffer to capture.
            assert!(shared.force_next_idr.load(Ordering::SeqCst));
        }
        assert!(rx.blocking_recv().is_none());
    }
}
