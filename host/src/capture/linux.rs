//! Opt-in Linux desktop. The command owns the desktop grant, so a transport
//! restart never shows another chooser or switches to a different screen.

mod options;
pub(crate) mod portal;
mod x11;

pub use options::{Options, Size, HELP};
use portal::Portal;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gstreamer_app::{gst, prelude::*, AppSink};
use gstreamer_video::{prelude::*, VideoFrameRef, VideoInfo};

use super::{frame_budget_for, frame_buffer, FrameSlot, RawFrame};
use crate::control::SharedControl;
use crate::supervisor::Publisher;

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Hold an exclusive lock across generations and restrict access to the
/// directory before a log or pairing code can land in it.
pub fn lock_settings() -> std::io::Result<std::fs::File> {
    use std::fs::{self, OpenOptions};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    let dir = crate::settings::app_data_dir()
        .ok_or_else(|| std::io::Error::other("No settings directory"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?;
    directory.set_permissions(fs::Permissions::from_mode(0o700))?;
    directory.try_lock().map_err(|e| {
        std::io::Error::other(format!(
            "Could not lock Linux settings. Is another mirror running? ({e})"
        ))
    })?;
    Ok(directory)
}

pub fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_SOCKET").is_some_and(|v| !v.is_empty())
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|s| s.eq_ignore_ascii_case("wayland"))
}

pub struct Mirror {
    pipeline: gst::Pipeline,
    portal: Option<Portal>,
    x11: Option<x11::Display>,
}

impl Mirror {
    pub fn open(shared: &mut SharedControl) -> Result<Self, Error> {
        Self::start(shared, Options::default())
    }

    pub fn start(shared: &mut SharedControl, options: Options) -> Result<Self, Error> {
        if options.tablet
            && (options.input
                || options.extend.is_some()
                || options.output.is_some()
                || options.sound)
        {
            return Err("Drawing tablet mode accepts only pen input".into());
        }
        gst::init()?;
        if options.tablet {
            // Tablet events carry normalized coordinates. The compositor
            // maps the virtual pen, with no screen sharing grant or frames.
            let input = crate::input::linux::Desktop::new(&options, None)?;
            shared.input = Arc::new(crate::input::InputThread::desktop(input));
            if options.deck {
                shared.deck = Arc::new(crate::deck::Deck::on_linux(None, false));
            }
            shared.linux_area = Some(crate::input::CaptureGeometry {
                left: 0,
                top: 0,
                width: 65536,
                height: 65536,
            });
            *shared.capture_geometry.lock() = shared.linux_area;
            shared.linux = Some(options);
            return Ok(Self {
                pipeline: gst::Pipeline::new(),
                portal: None,
                x11: None,
            });
        }
        // XWayland also sets DISPLAY. Never capture it as a fallback if the
        // user declines the portal or the desktop has no portal backend.
        let wayland = wayland();
        let (source, portal, x11) = if wayland {
            if options.output.is_some() {
                return Err("Choose a monitor through the Wayland portal".into());
            }
            eprintln!("Approve sharing in your desktop's screen picker.");
            let portal = Portal::choose(&options).map_err(|e| {
                format!("Wayland screen sharing was cancelled or unavailable ({e})")
            })?;
            (portal.source(&options), Some(portal), None)
        } else if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
            let x11 = x11::Display::open(
                options.extend,
                options.output.as_deref(),
                options.fps,
                options.input,
            )?;
            let area = x11.rect();
            eprintln!(
                "Sharing X11 area {}×{} at {},{}",
                area.width, area.height, area.left, area.top
            );
            *shared.capture_geometry.lock() = Some(area);
            (x11.source(options.fps), None, Some(x11))
        } else {
            return Err("Run inside a Wayland or X11 desktop session".into());
        };
        let pipeline = gst::parse::launch(&format!(
            "{source} ! videoconvert ! video/x-raw,format=BGRA ! appsink name=screen max-buffers=1 drop=true sync=false"
        ))?.downcast::<gst::Pipeline>().map_err(|_| "Missing capture pipeline")?;
        let sink = pipeline
            .by_name("screen")
            .and_then(|s| s.downcast::<AppSink>().ok())
            .ok_or("Missing GStreamer appsink")?;
        let mirror = Self {
            pipeline,
            portal,
            x11,
        };
        mirror.pipeline.set_state(gst::State::Playing)?;
        // A bad display or missing plugin must fail before the host advertises.
        let until = Instant::now() + Duration::from_secs(8);
        while sink
            .property::<Option<gst::Sample>>("last-sample")
            .is_none()
        {
            mirror.check()?;
            if Instant::now() >= until {
                return Err("The desktop did not deliver a picture in eight seconds".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let sample = sink
            .property::<Option<gst::Sample>>("last-sample")
            .ok_or("No desktop frame")?;
        let info = VideoInfo::from_caps(sample.caps().ok_or("Missing desktop format")?)?;
        let (width, height) = (info.width(), info.height());
        if let Some(display) = &mirror.x11 {
            let rect = display.rect();
            if (width, height) != (rect.width, rect.height) {
                return Err(format!(
                    "Requested {}×{} but X11 returned {width}×{height}",
                    rect.width, rect.height
                )
                .into());
            }
        } else {
            *shared.capture_geometry.lock() = Some(crate::input::CaptureGeometry {
                left: 0,
                top: 0,
                width,
                height,
            });
        }
        if let Some(portal) = &mirror.portal {
            portal.prepare_input((width, height))?;
        }
        let remote = mirror.portal.as_ref().and_then(Portal::controls);
        let input = crate::input::linux::Desktop::new(&options, remote.clone())?;
        shared.input = Arc::new(crate::input::InputThread::desktop(input));
        if options.deck {
            shared.deck = Arc::new(crate::deck::Deck::on_linux(remote, options.input));
        }
        shared.linux = Some(options);
        shared.linux_area = *shared.capture_geometry.lock();
        shared.linux_screen = Some(sink);
        Ok(mirror)
    }

    /// Quitting the share in the desktop's menu ends the command too.
    pub fn check(&self) -> Result<(), Error> {
        if let Some(display) = &self.x11 {
            display.check()?;
        }
        if self.portal.as_ref().is_some_and(|p| p.closed.is_finished()) {
            return Err("The desktop stopped screen sharing".into());
        }
        if let Some(bus) = self.pipeline.bus() {
            while let Some(message) = bus.pop() {
                match message.view() {
                    gst::MessageView::Error(e) => return Err(e.error().into()),
                    gst::MessageView::Eos(_) => return Err("Screen sharing ended".into()),
                    _ => (),
                }
            }
        }
        Ok(())
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn copy_rows(bytes: &[u8], stride: i32, width: u32, height: u32) -> Result<Vec<u8>, Error> {
    let stride = usize::try_from(stride)?;
    let row = width as usize * 4;
    let rows = height as usize;
    if width < 2 || height < 2 || stride < row || rows > bytes.len() / stride {
        return Err("Invalid BGRA desktop frame".into());
    }
    let mut data = frame_buffer(row * rows);
    for (from, to) in bytes
        .chunks_exact(stride)
        .take(rows)
        .zip(data.chunks_exact_mut(row))
    {
        to.copy_from_slice(&from[..row]);
    }
    Ok(data)
}

fn picture(sample: &gst::Sample) -> Result<(u32, u32, Arc<Vec<u8>>), Error> {
    let info = VideoInfo::from_caps(sample.caps().ok_or("Missing desktop format")?)?;
    let buffer = sample.buffer().ok_or("Missing desktop pixels")?;
    let frame = VideoFrameRef::from_buffer_ref_readable(buffer, &info)?;
    let (width, height) = (frame.width(), frame.height());
    let data = copy_rows(frame.plane_data(0)?, frame.plane_stride()[0], width, height)?;
    Ok((width, height, Arc::new(data)))
}

pub(super) fn run(
    sink: &AppSink,
    slot: &FrameSlot,
    publisher: Publisher,
    frame_number: &mut u64,
) -> Result<(), Error> {
    let shared = publisher.shared;
    let mut last = None;
    let mut sent = Instant::now();
    while !super::stopping(shared, publisher.generation) {
        super::heartbeat(&shared.hb_capture_loop_ms);
        if last.is_some() && !shared.client_connected() {
            // The single-slot sink keeps only the newest picture. Avoid
            // copying or encoding the desktop for an empty room.
            super::hold_heartbeats(shared);
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        let sample = sink.try_pull_sample(gst::ClockTime::from_mseconds(35));
        let cached = sample.is_none();
        if let Some(sample) = sample {
            let frame = picture(&sample)?;
            if let Some(area) = shared.linux_area {
                if (frame.0, frame.1) != (area.width, area.height) {
                    return Err(
                        "Display dimensions changed. Restart sharing to select the new size."
                            .into(),
                    );
                }
            }
            last = Some(frame);
        } else if !super::keepalive_due(
            sent.elapsed(),
            shared.force_next_idr.load(Ordering::SeqCst),
            last.is_some(),
        ) {
            continue;
        }
        let Some((width, height, data)) = &last else {
            continue;
        };
        if !super::note_frame(publisher, (*width, *height)) {
            break;
        }
        *frame_number += 1;
        sent = Instant::now();
        slot.publish(RawFrame {
            frame_number: *frame_number,
            timestamp: sent,
            data: Arc::clone(data),
            width: *width,
            height: *height,
            cached,
        });
        let budget = frame_budget_for(shared.effective_fps());
        std::thread::sleep(budget.saturating_sub(sent.elapsed()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_rows_skip_stride_padding_and_leave_ffmpeg_padding() {
        let image = copy_rows(
            &[1; 12].into_iter().chain([2; 12]).collect::<Vec<_>>(),
            12,
            2,
            2,
        )
        .unwrap();
        assert_eq!(&image[..8], &[1; 8]);
        assert_eq!(&image[8..16], &[2; 8]);
        assert_eq!(&image[16..], &[0; super::super::FRAME_PADDING]);
        assert!(copy_rows(&[1; 16], 12, 2, 2).is_err());
        assert!(copy_rows(&[1; 16], 4, 2, 2).is_err());
        assert!(copy_rows(&[1; 16], -8, 2, 2).is_err());
    }
}
