//! What turning a frame of a rotated screen costs, beside a plain copy of an
//! upright one. Prints times and passes: other work on the PC shows in them.
//! `cargo test --release -p eternal-host --test rotated_copy -- --ignored --nocapture`

use std::time::Instant;

use eternal_host::capture::frame_buffer;
use eternal_host::capture::rotation::{copy_upright, Rotation};

#[test]
#[ignore = "measurement; run with --release --ignored --nocapture"]
fn turning_a_frame() {
    for (width, height) in [(1920u32, 1080u32), (2560, 1440), (3840, 2160)] {
        let source_row_bytes = width as usize * 4;
        let source = vec![0x5Au8; source_row_bytes * height as usize];
        let mut target = frame_buffer(source.len());
        for rotation in [
            Rotation::Identity,
            Rotation::Rotate90,
            Rotation::Rotate180,
            Rotation::Rotate270,
        ] {
            let mut times: Vec<_> = (0..61)
                .map(|_| {
                    let started = Instant::now();
                    copy_upright(
                        rotation,
                        |y| &source[y * source_row_bytes..][..source_row_bytes],
                        (width, height),
                        &mut target,
                        rotation.upright((width, height)).0 as usize * 4,
                    );
                    started.elapsed()
                })
                .collect();
            times.sort();
            eprintln!(
                "{width}x{height} {rotation:?}: median {:.2?}, 95th percentile {:.2?}",
                times[30], times[57]
            );
        }
    }
}
