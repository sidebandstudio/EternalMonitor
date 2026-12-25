//! Converts the next picture while the encoder has the one before. One after
//! the other, both had to fit between two pictures: a second screen of
//! 2670x1878 needed about 7 of the 8.3 ms it has at 120 a second, and lost
//! pictures when some took longer.
//!
//! No picture reaches the encoder older or later than without this (see
//! [`FrameSlot`]). For each one encoded, at most one is converted for nothing.

use std::thread::JoinHandle;
use std::time::Instant;

use ffmpeg_next::frame::Video;
use tracing::warn;

use super::{encoded_size, input};
use crate::capture::{Converted, FrameSlot, RawFrame};

/// The thread. It ends when this is dropped.
pub(super) struct Converter {
    frames: FrameSlot,
    thread: Option<JoinHandle<()>>,
}

impl Converter {
    pub(super) fn start(frames: &FrameSlot) -> Option<Self> {
        let theirs = frames.handle();
        let thread = std::thread::Builder::new()
            .name("convert-ahead".into())
            .spawn(move || run(&theirs))
            .inspect_err(|error| warn!(%error, "Converting and encoding one after the other"))
            .ok()?;
        Some(Self {
            frames: frames.handle(),
            thread: Some(thread),
        })
    }
}

impl Drop for Converter {
    fn drop(&mut self) {
        self.frames.end_ahead();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(frames: &FrameSlot) {
    let mut scaler = Scaler::default();
    while let Some((frame, mut picture)) = frames.next_ahead() {
        let started = Instant::now();
        // The encode loop converts it itself then, and has the error.
        let of = scaler
            .convert(&frame, &mut picture)
            .then_some((frame.frame_number, frame.timestamp));
        let converted = Converted {
            picture,
            of,
            took: started.elapsed(),
        };
        frames.finish_ahead(frame, converted);
    }
}

type Shape = (ffmpeg_next::format::Pixel, u32, u32);

/// swscale for the pictures of the session it was made for.
#[derive(Default)]
struct Scaler(Option<(Shape, Option<input::Scaler>)>);

impl Scaler {
    fn convert(&mut self, frame: &RawFrame, picture: &mut Video) -> bool {
        let shape = (picture.format(), picture.width(), picture.height());
        if encoded_size(frame.width, frame.height) != (shape.1, shape.2) || frame.data.is_empty() {
            return false;
        }
        if self.0.as_ref().is_none_or(|(of, _)| *of != shape) {
            self.0 = input::conversion_context(shape.0, shape.1, shape.2, input::scaler_threads())
                .ok()
                .map(|scaler| (shape, scaler));
        }
        let Some((_, scaler)) = self.0.as_mut() else {
            return false;
        };
        let row_bytes = frame.width as usize * 4;
        input::fill(scaler.as_mut(), &frame.data, row_bytes, picture).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use ffmpeg_next::format::Pixel;

    use super::*;
    use crate::capture::{frame_buffer, frame_slot, Taken};

    fn a_frame(number: u64, (width, height): (u32, u32)) -> RawFrame {
        let mut data = frame_buffer((width * height * 4) as usize);
        for (at, byte) in data.iter_mut().enumerate() {
            *byte = (at as u64 * 7 + at as u64 / 251 + number * 31) as u8;
        }
        RawFrame {
            frame_number: number,
            timestamp: Instant::now(),
            data: Arc::new(data),
            width,
            height,
            cached: false,
            #[cfg(target_os = "macos")]
            surface: None,
        }
    }

    fn take(frames: &FrameSlot) -> RawFrame {
        match frames.take_within(Duration::from_secs(10), &mut None) {
            Taken::Frame(frame) => frame,
            other => panic!("{other:?}"),
        }
    }

    /// Waits until the thread has converted, or left alone, what there is.
    fn settles(frames: &FrameSlot) {
        while !frames.converted_one() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_picture_converted_ahead_is_the_same_to_the_last_byte() {
        ffmpeg_next::init().unwrap();
        for format in [Pixel::YUV420P, Pixel::NV12, Pixel::BGRA] {
            // The second one has a last column and row too many.
            for size in [(642, 362), (643, 363), (320, 200)] {
                let (producer, frames) = frame_slot();
                let _converter = Converter::start(&frames).unwrap();
                let (width, height) = encoded_size(size.0, size.1);
                for number in 0..5 {
                    let frame = a_frame(number, size);
                    let mut expected = Video::new(format, width, height);
                    assert!(Scaler::default().convert(&frame, &mut expected));
                    frames.convert_ahead(Video::new(format, width, height));
                    producer.publish(frame.clone());
                    settles(&frames);
                    assert_eq!(take(&frames).frame_number, number);
                    let done = frames.converted().unwrap();
                    assert_eq!(done.of, Some((number, frame.timestamp)));
                    for plane in 0..expected.planes() {
                        let (stride, rows) = (expected.stride(plane), expected.plane_height(plane));
                        let bytes = match (format, plane) {
                            (Pixel::BGRA, _) => width * 4,
                            (Pixel::NV12, 1) => width,
                            _ => expected.plane_width(plane),
                        } as usize;
                        for row in 0..rows as usize {
                            let row = row * stride..row * stride + bytes;
                            assert!(
                                done.picture.data(plane)[row.clone()] == expected.data(plane)[row],
                                "{format:?} {size:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_newer_picture_wins_over_a_converted_one() {
        ffmpeg_next::init().unwrap();
        let (producer, frames) = frame_slot();
        let converter = Converter::start(&frames).unwrap();
        let picture = || Video::new(Pixel::YUV420P, 64, 64);
        frames.convert_ahead(picture());
        producer.publish(a_frame(1, (64, 64)));
        settles(&frames);
        // It isn't converted: for each one encoded, one at most for nothing.
        producer.publish(a_frame(2, (64, 64)));
        assert_eq!(take(&frames).frame_number, 2);
        assert_eq!(frames.converted().unwrap().of.unwrap().0, 1);

        // Nobody asked, so nothing is converted.
        producer.publish(a_frame(3, (64, 64)));
        assert_eq!(take(&frames).frame_number, 3);
        assert!(frames.converted().is_none());

        // Asked, but the encoder was free first: the picture comes back.
        frames.convert_ahead(picture());
        assert!(matches!(
            frames.take_within(Duration::ZERO, &mut None),
            Taken::Nothing
        ));
        assert!(frames.converted().unwrap().of.is_none());

        // Another size than the session's: the encode loop sees to it.
        frames.convert_ahead(picture());
        producer.publish(a_frame(4, (128, 64)));
        settles(&frames);
        assert_eq!(take(&frames).frame_number, 4);
        assert!(frames.converted().unwrap().of.is_none());

        // The last one is taken before the end is seen, as without this.
        frames.convert_ahead(picture());
        producer.publish(a_frame(5, (64, 64)));
        settles(&frames);
        producer.close();
        assert_eq!(take(&frames).frame_number, 5);
        assert!(matches!(
            frames.take_within(Duration::ZERO, &mut None),
            Taken::Closed
        ));
        drop(converter);
    }

    /// The encoder is free while the next picture is still being converted.
    #[test]
    fn a_picture_that_is_being_converted_is_waited_for() {
        ffmpeg_next::init().unwrap();
        let (producer, frames) = frame_slot();
        let first = a_frame(1, (64, 64));
        frames.convert_ahead(Video::new(Pixel::YUV420P, 64, 64));
        producer.publish(first.clone());
        let (frame, picture) = frames.next_ahead().unwrap();
        producer.publish(a_frame(2, (64, 64)));
        let taker = frames.handle();
        let taker = std::thread::spawn(move || take(&taker).frame_number);
        while !frames.is_waited_for() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let done = Converted {
            picture,
            of: Some((1, first.timestamp)),
            took: Duration::from_millis(3),
        };
        frames.finish_ahead(frame, done);
        assert_eq!(taker.join().unwrap(), 1);
        assert_eq!(frames.converted().unwrap().of.unwrap().0, 1);
        // The newer one is there for the next time.
        assert_eq!(take(&frames).frame_number, 2);
    }

    /// Capture recycles its buffers, so none is held longer than before: a
    /// newer picture frees that of the converted one.
    #[test]
    fn a_converted_picture_gives_captures_buffer_back_when_a_newer_one_comes() {
        ffmpeg_next::init().unwrap();
        let (producer, frames) = frame_slot();
        let _converter = Converter::start(&frames).unwrap();
        let first = a_frame(1, (64, 64));
        let buffer = Arc::clone(&first.data);
        frames.convert_ahead(Video::new(Pixel::YUV420P, 64, 64));
        producer.publish(first);
        settles(&frames);
        assert_eq!(Arc::strong_count(&buffer), 2);
        producer.publish(a_frame(2, (64, 64)));
        assert_eq!(Arc::strong_count(&buffer), 1);
    }
}
