use super::*;

/// Sends five frames of `size` to a session just opened and says how many it
/// took, how many packets came back meanwhile, and what stopped it, if
/// anything did. Only packets available before flushing are counted, so
/// a delayed output packet is not itself a refusal.
fn encode_five(
    state: &mut EncoderState,
    size: (u32, u32),
    mut before_send: impl FnMut(&mut EncoderState, u64),
) -> String {
    let start = Instant::now();
    let mut packets = 0;
    let encode = |n: u64| {
        let rows = synthetic_capture(size.0, size.1, n);
        state
            .convert(&rows, size.0 as usize * 4)
            .map_err(|error| format!("frame {n} was not converted ({error})"))?;
        let captured = start + Duration::from_micros(n * 16_667);
        let pts = state.next_pts(captured, n);
        state.frame.set_pts(Some(pts));
        before_send(state, n);
        state
            .send_frame(pts, captured, n)
            .map_err(|error| format!("frame {n} was not submitted ({error})"))?;
        loop {
            match state.encoder.receive_packet(&mut state.packet) {
                Ok(()) => packets += 1,
                Err(error) if is_eagain(&error) => return Ok(()),
                Err(error) => return Err(format!("no packet after frame {n} ({error})")),
            }
        }
    };
    let stopped = (1..=5).try_for_each(encode).err();
    let submitted = state.frames_submitted;
    let mut report = format!("{submitted} of 5 frames submitted, {packets} packets");
    if let Some(why) = stopped {
        report += &format!(", FAILED: {why}");
    }
    report
}

/// Native: the sizes each hardware encoder in this FFmpeg build takes on this
/// PC: portrait iPads, and both sides of [`H264_HARDWARE_MAX_SIDE`]. Prints a
/// `LIMIT` line for each.
/// `cargo test -p eternal-host --lib hardware_encoders_open_at -- --ignored --nocapture`
#[test]
#[ignore = "native: needs a hardware encoder"]
fn hardware_encoders_open_at() {
    ffmpeg_next::init().unwrap();
    for name in [
        "h264_nvenc",
        "hevc_nvenc",
        "h264_amf",
        "hevc_amf",
        "h264_qsv",
        "hevc_qsv",
        "h264_videotoolbox",
        "hevc_videotoolbox",
    ] {
        if ffmpeg_next::encoder::find_by_name(name).is_none() {
            continue;
        }
        for size in [
            (1488, 2266),
            (1640, 2360),
            (1668, 2420),
            (2048, 2732),
            (2064, 2752),
            (2160, 3840),
            // Smaller candidates for tall portrait and ultrawide displays.
            // Measure these even on cards that take the full picture.
            (1296, 2304),
            (1600, 2304),
            (4096, 1152),
            (1152, 4096),
            (1216, 4320),
            (4096, 4096),
            (4098, 1440),
            (5120, 1440),
            (1440, 5120),
            (8192, 4320),
        ] {
            let opened = EncoderState::new(
                a_publisher(),
                name,
                size.0,
                size.1,
                8_000_000,
                60,
                &mut EncoderInput::Yuv420,
                Opening::First,
                &mut || {},
            );
            let result = match opened {
                Err(error) => format!("did not open ({error})"),
                Ok(mut state) => {
                    format!("opens, {}", encode_five(&mut state, size, |_, _| {}))
                }
            };
            eprintln!("LIMIT {name} {}x{}: {result}", size.0, size.1);
        }
    }
}

#[test]
fn the_size_report_counts_the_frames_an_encoder_took() {
    ffmpeg_next::init().unwrap();
    let report = encode_five(&mut libx264_at(640, 360), (640, 360), |_, _| {});
    assert_eq!(report, "5 of 5 frames submitted, 5 packets");
}

/// The report said "from 5 frames" whatever the encoder took, and left the
/// refusal out.
#[test]
fn the_size_report_names_the_frame_an_encoder_refused() {
    ffmpeg_next::init().unwrap();
    for (refused, taken) in [(1, 0), (3, 2)] {
        let report = encode_five(&mut libx264_at(640, 360), (640, 360), |state, n| {
            if n == refused {
                // A session told that its stream ended takes no more frames.
                state.encoder.send_eof().unwrap();
            }
        });
        let error = ffmpeg_next::Error::Eof;
        assert_eq!(
            report,
            format!(
                "{taken} of 5 frames submitted, {taken} packets, \
                 FAILED: frame {refused} was not submitted ({error})"
            )
        );
    }
}
