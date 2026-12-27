//! Shows a moving test picture in the camera programs on this PC see, without
//! a device: `test_camera start` runs until `test_camera stop`, which also
//! takes the camera out of the programs' lists. Setup, or somebody with
//! administrator rights, must have registered the DLL in `camera/`.

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::time::{Duration, Instant};

    use eternal_host::camera::pc_camera::{remove, PcCamera};
    use eternal_host::camera::Programs;
    use eternal_wire::camera::feed::SIZES;
    use windows::core::w;
    use windows::Win32::Foundation::WAIT_TIMEOUT;
    use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

    // SAFETY: an event of our own, which lives until this process ends.
    let stop = unsafe { CreateEventW(None, true, false, w!("Local\\EternalMonitor.TestCamera"))? };
    match std::env::args().nth(1).as_deref() {
        Some("start") => {}
        Some("stop") => {
            // SAFETY: as above.
            unsafe { SetEvent(stop)? };
            remove().map_err(|problem| format!("{problem:?}"))?;
            println!("The test camera is gone.");
            return Ok(());
        }
        _ => return Err("test_camera start | stop".into()),
    }

    let started = Instant::now();
    let mut camera = PcCamera::open().map_err(|problem| format!("{problem:?}"))?;
    println!(
        "The test camera runs. It took {} ms to make.",
        started.elapsed().as_millis()
    );
    let mut taken = None;
    let mut next = Instant::now();
    loop {
        // Windows' clock makes a wait longer: the next one makes up for it.
        next = Instant::now().max(next + Duration::from_nanos(33_333_333));
        let wait = next.saturating_duration_since(Instant::now());
        // SAFETY: as above.
        if unsafe { WaitForSingleObject(stop, wait.as_millis() as u32) } != WAIT_TIMEOUT {
            return Ok(());
        }
        let wanted = camera.wanted().map(|taken| taken.size);
        if wanted != taken {
            match wanted {
                Some(size) => println!("A program takes {:?}.", SIZES[size]),
                None => println!("No program takes the picture."),
            }
            taken = wanted;
        }
        if let Some(size) = wanted {
            let time = started.elapsed().as_millis() as usize;
            camera.show(size, &mut |to| draw(to, SIZES[size].width as usize, time));
        }
    }
}

/// Red on the left, blue on the right, and a white bar that goes from left to
/// right once in two seconds: a mirrored or a frozen picture is seen at once.
#[cfg(windows)]
fn draw(to: &mut [u8], width: usize, time: usize) {
    const RED: [u8; 3] = [82, 90, 240];
    const BLUE: [u8; 3] = [41, 240, 110];
    let luma = to.len() / 3 * 2;
    let bar = width * (time % 2000) / 2000;
    let (light, colour) = to.split_at_mut(luma);
    for line in light.chunks_exact_mut(width) {
        line[..width / 2].fill(RED[0]);
        line[width / 2..].fill(BLUE[0]);
        line[bar..(bar + width / 40).min(width)].fill(235);
    }
    for line in colour.chunks_exact_mut(width) {
        for (x, two) in line.as_chunks_mut().0.iter_mut().enumerate() {
            *two = if x < width / 4 {
                [RED[1], RED[2]]
            } else {
                [BLUE[1], BLUE[2]]
            };
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The camera is for programs on Windows 11.");
}
