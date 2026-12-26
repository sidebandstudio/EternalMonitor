//! Known colours through real encoders. A stream's label (its SPS's
//! `matrix_coefficients`) must name the table its pictures were converted
//! with, because the iPad goes by it ([`eternal_wire::v2::control::MORE_COLOURS`]).

use ffmpeg_next::color::Space;
use ffmpeg_next::format::Pixel;

use super::*;

/// Eight in a row, four rows.
const COLOURS: [[u8; 3]; 32] = {
    let mut colours = [[0; 3]; 32];
    let named = [
        [0, 0, 0],
        [255, 255, 255],
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [255, 255, 0],
        [0, 255, 255],
        [255, 0, 255],
        [200, 120, 40],
        [90, 60, 200],
        [240, 200, 180],
        [120, 80, 60],
        [30, 215, 96],
        [88, 101, 242],
        [255, 69, 0],
        [0, 120, 215],
    ];
    let mut n = 0;
    while n < 16 {
        colours[n] = named[n];
        colours[n + 16] = [(n as u8 + 1) * 15; 3];
        n += 1;
    }
    colours
};

/// The colours as a captured screen.
fn screen(width: usize, height: usize) -> Vec<u8> {
    let mut rows = crate::capture::frame_buffer(width * height * 4);
    let (pixels, _) = rows[..width * height * 4].as_chunks_mut::<4>();
    for (at, pixel) in pixels.iter_mut().enumerate() {
        let (x, y) = (at % width, at / width);
        let [red, green, blue] = COLOURS[y * 4 / height * 8 + x * 8 / width];
        *pixel = [blue, green, red, 255];
    }
    rows
}

/// Y, Cb and Cr of a colour, video range, as `label` says.
fn converted([red, green, blue]: [u8; 3], label: Space) -> [f64; 3] {
    let (kr, kb) = match label {
        // Without a label the iPad takes ours.
        Space::BT709 | Space::Unspecified => (0.2126, 0.0722),
        Space::BT470BG | Space::SMPTE170M => (0.299, 0.114),
        other => panic!("the iPad doesn't know {other:?}"),
    };
    let [red, green, blue] = [red, green, blue].map(|c| f64::from(c) / 255.0);
    let luma = kr * red + (1.0 - kr - kb) * green + kb * blue;
    [
        16.0 + 219.0 * luma,
        128.0 + 112.0 * (blue - luma) / (1.0 - kb),
        128.0 + 112.0 * (red - luma) / (1.0 - kr),
    ]
}

/// Y, Cb and Cr in the middle of each colour.
fn seen(frame: &ffmpeg_next::frame::Video) -> [[f64; 3]; 32] {
    let (width, height) = (frame.width() as usize, frame.height() as usize);
    std::array::from_fn(|colour| {
        let (x, y) = (
            (colour % 8 * 2 + 1) * width / 16,
            (colour / 8 * 2 + 1) * height / 8,
        );
        let at = |plane: usize, x: usize, y: usize| {
            f64::from(frame.data(plane)[y * frame.stride(plane) + x])
        };
        match frame.format() {
            Pixel::NV12 => {
                let pair = x / 2 * 2;
                [at(0, x, y), at(1, pair, y / 2), at(1, pair + 1, y / 2)]
            }
            _ => [at(0, x, y), at(1, x / 2, y / 2), at(2, x / 2, y / 2)],
        }
    })
}

/// The furthest any value is from what `label` promises.
fn furthest(seen: &[[f64; 3]; 32], label: Space) -> f64 {
    let off = |(seen, colour): (&[f64; 3], &[u8; 3])| {
        let promised = converted(*colour, label);
        std::array::from_fn::<f64, 3, _>(|n| (seen[n] - promised[n]).abs())
    };
    let all = seen.iter().zip(&COLOURS).flat_map(off);
    all.fold(0.0, f64::max)
}

/// The last of these pictures, and its label.
fn decoded(pictures: &[impl AsRef<[u8]>], hevc: bool) -> ([[f64; 3]; 32], Space) {
    use ffmpeg_next::codec::{decoder, Context, Id};
    let id = if hevc { Id::HEVC } else { Id::H264 };
    let codec = decoder::find(id).unwrap();
    let mut decoder = Context::new_with_codec(codec).decoder().video().unwrap();
    let mut last = None;
    let mut frame = ffmpeg_next::frame::Video::empty();
    for picture in pictures {
        let packet = ffmpeg_next::Packet::copy(picture.as_ref());
        decoder.send_packet(&packet).unwrap();
        while decoder.receive_frame(&mut frame).is_ok() {
            last = Some((seen(&frame), frame.color_space()));
        }
    }
    decoder.send_eof().unwrap();
    while decoder.receive_frame(&mut frame).is_ok() {
        last = Some((seen(&frame), frame.color_space()));
    }
    last.expect("a picture")
}

/// Each picture as sent, and what the encoder was given.
type Streamed = (Vec<Vec<u8>>, Pixel);

/// What `name` makes of `count` pictures of the colours.
fn streamed(
    name: &str,
    input: EncoderInput,
    (width, height): (usize, usize),
    count: i64,
) -> Result<Streamed, Box<dyn std::error::Error + Send + Sync>> {
    ffmpeg_next::init().unwrap();
    let publisher = Publisher::live(Box::leak(Box::new(SharedControl::new(0, 8_000_000))));
    let mut state = EncoderState::new(
        publisher,
        name,
        width as u32,
        height as u32,
        15_000_000,
        60,
        &mut { input },
        Opening::First,
        &mut || {},
    )?;
    let screen = screen(width, height);
    let mut pictures = Vec::new();
    let mut take = |state: &mut EncoderState| {
        while state.encoder.receive_packet(&mut state.packet).is_ok() {
            pictures.push(state.packet.data().unwrap().to_vec());
        }
    };
    for number in 0..count {
        state.convert(&screen, width * 4)?;
        state.frame.set_pts(Some(number * 16_667));
        state.encoder.send_frame(&state.frame)?;
        take(&mut state);
    }
    state.encoder.send_eof()?;
    take(&mut state);
    Ok((pictures, state.frame.format()))
}

/// The processor's encoders. The pictures of `proto/testdata/colours` are the
/// ones the app's tests show (`ColourTests.swift`): a PC that converts or
/// labels in another way fails here, and an app that shows them in another
/// way fails there.
#[test]
fn pictures_are_bt709_and_say_so() {
    let shown: [(&str, bool, &[u8]); 2] = [
        (
            "libx264",
            false,
            include_bytes!("../../../proto/testdata/colours/bt709.h264"),
        ),
        (
            "libx265",
            true,
            include_bytes!("../../../proto/testdata/colours/bt709.h265"),
        ),
    ];
    ffmpeg_next::init().unwrap();
    for (name, hevc, shown) in shown {
        let (shown, label) = decoded(&[shown], hevc);
        assert_eq!(label, Space::BT709, "{name}");
        assert!(furthest(&shown, label) <= 1.5, "{name}: {shown:?}");
        if ffmpeg_next::encoder::find_by_name(name).is_none() {
            continue;
        }
        let (stream, _) = streamed(name, EncoderInput::Automatic, (256, 128), 5).unwrap();
        let (ours, label) = decoded(&stream, hevc);
        assert_eq!(label, Space::BT709, "{name}");
        let off = furthest(&ours, label);
        assert!(off <= 1.5, "{name} is {off:.1} off: {ours:?}");
    }
}

/// swscale, for every encoder that isn't given BGRA.
#[test]
fn both_inputs_are_converted_with_bt709() {
    ffmpeg_next::init().unwrap();
    let rows = screen(256, 128);
    for format in [Pixel::YUV420P, Pixel::NV12] {
        for threads in [1, 4] {
            let mut scaler = input::conversion_context(format, 256, 128, threads)
                .unwrap()
                .unwrap();
            let mut frame = ffmpeg_next::frame::Video::new(format, 256, 128);
            input::convert_packed_bgra(&mut scaler, &rows, 256 * 4, &mut frame).unwrap();
            let seen = seen(&frame);
            let off = furthest(&seen, Space::BT709);
            assert!(off <= 1.0, "{format:?} on {threads} threads: {off:.1} off");
            for (seen, [red, green, blue]) in seen.iter().zip(COLOURS) {
                if red == green && green == blue {
                    assert_eq!(seen[1..], [128.0; 2], "{format:?}: {red} is no grey");
                }
            }
        }
    }
}

/// Native, for each graphics card's encoder this PC opens: what its stream
/// says is how it was converted, also where the card converts. With
/// `ETERNAL_COLOURS_OUT`, a folder, keeps each stream's first picture.
/// `cargo test -p eternal-host --lib every_encoder_labels -- --ignored --nocapture`
#[test]
#[ignore = "native: needs a graphics card"]
fn every_encoder_labels_what_it_streams() {
    let out = std::env::var_os("ETERNAL_COLOURS_OUT").map(PathBuf::from);
    let mut wrong = Vec::new();
    for name in [
        "h264_nvenc",
        "hevc_nvenc",
        "h264_amf",
        "hevc_amf",
        "h264_qsv",
        "hevc_qsv",
        "libx264",
    ] {
        let hevc = is_hevc_encoder(name);
        for size in [(256, 128), (1920, 1080), (2670, 1878), (5120, 1440)] {
            for input in [EncoderInput::Automatic, EncoderInput::Yuv420] {
                let (stream, format) = match streamed(name, input, size, 20) {
                    Ok(streamed) => streamed,
                    Err(error) => {
                        eprintln!("COLOURS {name} {size:?} {input:?}: not here, {error}");
                        continue;
                    }
                };
                let (seen, label) = decoded(&stream, hevc);
                let off = furthest(&seen, label);
                eprintln!(
                    "COLOURS {name} {size:?} {input:?}: sent {format:?}, says {label:?}, {off:.1} off that; BT.709 {:.1}, BT.601 {:.1}",
                    furthest(&seen, Space::BT709), furthest(&seen, Space::BT470BG)
                );
                if off > 2.0 {
                    wrong.push(format!("{name} {size:?} {input:?}"));
                }
                if let Some(out) = &out {
                    let end = if hevc { "h265" } else { "h264" };
                    let file = format!("{name}-{}x{}-{input:?}.{end}", size.0, size.1);
                    std::fs::write(out.join(file), &stream[0]).unwrap();
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}
