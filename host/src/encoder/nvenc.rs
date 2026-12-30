//! Where an NVENC session keeps its pictures.
//!
//! On its own, FFmpeg opens NVENC on a new CUDA context, which takes several
//! hundred MB of graphics memory before the first picture. The same session on
//! a Direct3D 11 device takes a fraction of it. Pictures come from ordinary
//! memory either way, so the card that shows the screen can be another one.
//!
//! A card or driver that does not take this goes back to CUDA by itself: when
//! the session does not open, and when an open one fails.

use std::fmt::Display;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ffmpeg_next::codec::encoder::video::{Encoder, Video};
use ffmpeg_next::ffi::{av_hwdevice_ctx_create, AVHWDeviceType};
use tracing::{info, warn};

/// Past this, an open on Direct3D counts as failed for the next one: the
/// stream had to start without it.
const SLOW: Duration = super::FIRST_PICTURE_WAIT;

pub(super) static DIRECT3D: Direct3d = Direct3d::new();

/// Whether sessions open on Direct3D.
pub(super) struct Direct3d {
    /// One failed there. Kept until Restart, as for encoders that do not open.
    failed: AtomicBool,
    /// Calls that have not returned.
    inside: AtomicUsize,
}

/// A call to a session on Direct3D, until dropped.
pub(super) struct Inside<'a>(&'a Direct3d);

impl Drop for Inside<'_> {
    fn drop(&mut self) {
        self.0.inside.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Direct3d {
    const fn new() -> Self {
        Self {
            failed: AtomicBool::new(false),
            inside: AtomicUsize::new(0),
        }
    }

    /// Only one session encodes at a time, so a call still inside hangs.
    fn usable(&self) -> bool {
        !self.failed.load(Ordering::SeqCst) && self.inside.load(Ordering::SeqCst) == 0
    }

    pub(super) fn enter(&self) -> Inside<'_> {
        self.inside.fetch_add(1, Ordering::SeqCst);
        Inside(self)
    }

    /// The open session failed: the next one opens on CUDA.
    pub(super) fn session_failed(&self, encoder: &str, error: &str) {
        self.failed.store(true, Ordering::SeqCst);
        warn!(
            encoder,
            error, "NVENC failed on Direct3D; opening it on CUDA until Restart"
        );
    }

    /// The user clicked Restart, maybe after a driver update.
    pub(super) fn forget(&self) {
        self.failed.store(false, Ordering::SeqCst);
    }

    fn open<T, E: Display>(
        &self,
        encoder: &str,
        direct3d: impl FnOnce() -> Result<T, E>,
        cuda: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        if !self.usable() {
            info!(
                encoder,
                "Opening NVENC on CUDA: it failed on Direct3D earlier"
            );
            return cuda();
        }
        let started = Instant::now();
        let opened = {
            let _inside = self.enter();
            direct3d()
        };
        match opened {
            Ok(session) => {
                if started.elapsed() > SLOW {
                    self.failed.store(true, Ordering::SeqCst);
                }
                Ok(session)
            }
            Err(error) => {
                let session = cuda()?;
                // With CUDA failing too, the fault was not Direct3D's.
                self.failed.store(true, Ordering::SeqCst);
                warn!(encoder, %error, "NVENC did not open on Direct3D; it runs on CUDA until Restart");
                Ok(session)
            }
        }
    }
}

/// Release the previous session once the new open is under way. If the
/// card refused a second session, retry once with the slot free and on
/// the original deadline. A parked or stalled open still owns the lane.
pub(super) fn at_new_size<T, P>(
    prior: Option<P>,
    name: &str,
    by: Instant,
    mut open: impl FnMut(super::Opening) -> Result<T, Box<dyn std::error::Error + Send + Sync>>,
) -> Result<T, Box<dyn std::error::Error + Send + Sync>> {
    if prior.is_some() && name.ends_with("_nvenc") {
        let result = open(super::Opening::Replacing(by));
        match result {
            Err(error) if !super::is_open_stall(error.as_ref()) => {}
            other => return other,
        }
    }
    drop(prior);
    open(super::first_open(name, by))
}

/// Opens NVENC on Direct3D, or on CUDA where that fails.
pub(super) fn open(
    name: &str,
    context: &impl super::NewContext,
) -> Result<Encoder, ffmpeg_next::Error> {
    DIRECT3D.open(
        name,
        || {
            if fault().as_deref() == Some("open") {
                return Err(ffmpeg_next::Error::External);
            }
            crate::diagnostics::while_probing(|| {
                let encoder = context()?;
                let options = session_options(
                    name,
                    encoder.format(),
                    (encoder.width(), encoder.height()),
                    encoder.frame_rate(),
                    std::env::var("ETERNAL_NVENC_PRESET").ok().as_deref(),
                );
                open_on_direct3d(encoder, options, card())
            })
        },
        || {
            let encoder = context()?;
            encoder.open_with(super::encoder_options(name))
        },
    )
}

/// For tests of the way back to CUDA: `open` fails the open on Direct3D, a
/// number fails the session there after as many pictures.
fn fault() -> Option<String> {
    std::env::var("ETERNAL_FAULT_DIRECT3D").ok()
}

pub(super) fn fault_after() -> Option<u64> {
    fault()?.trim().parse().ok()
}

/// P3 preserves more text detail at the same bitrate in the H.264 desktop
/// path. At larger sizes or higher rates its cost can exceed one frame.
/// Keep the fast preset for those, unknown frame rates and fallback paths.
fn session_options<'a>(
    name: &'a str,
    format: ffmpeg_next::format::Pixel,
    (width, height): (u32, u32),
    rate: ffmpeg_next::Rational,
    preset: Option<&str>,
) -> ffmpeg_next::Dictionary<'a> {
    let mut options = options(name);
    if name == "h264_nvenc"
        && format == ffmpeg_next::format::Pixel::BGRA
        && (1..=4_000_000).contains(&(u64::from(width) * u64::from(height)))
        && rate.numerator() > 0
        && rate.denominator() > 0
        && i64::from(rate.numerator()) <= 60 * i64::from(rate.denominator())
        && !preset.is_some_and(|value| value.trim().eq_ignore_ascii_case("p1"))
    {
        options.set("preset", "p3");
    }
    options
}

/// Base options for sessions and probes on Direct3D.
pub(super) fn options(name: &str) -> ffmpeg_next::Dictionary<'_> {
    let mut options = super::encoder_options(name);
    // Each picture is out before the next goes in (no delay, no B-frames), so
    // three of FFmpeg's usual four input pictures would stay empty.
    options.set("surfaces", "1");
    // As many earlier pictures as an encoder at this preset really uses: with
    // fewer, H.264 spends a tenth more on text that scrolls. Left to itself
    // the driver keeps room for as many as the level allows.
    let references = if super::is_hevc_encoder(name) {
        "1"
    } else {
        "3"
    };
    options.set("dpb_size", references);
    options
}

/// Opens the session on a Direct3D 11 device of its own, on the card at this
/// place in Windows' list. Fails on a card of another make. AMF opens on a
/// chosen card this way too (see [`super::amf`]).
pub(super) fn open_on_direct3d(
    mut encoder: Video,
    options: ffmpeg_next::Dictionary<'_>,
    card: Option<u32>,
) -> Result<Encoder, ffmpeg_next::Error> {
    let card = card.ok_or(ffmpeg_next::Error::StreamNotFound)?;
    let card = std::ffi::CString::new(card.to_string()).expect("a number");
    // The context owns the device from here and lets it go when it is freed.
    let made = unsafe {
        av_hwdevice_ctx_create(
            &mut (*encoder.as_mut_ptr()).hw_device_ctx,
            AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
            card.as_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    if made < 0 {
        return Err(ffmpeg_next::Error::from(made));
    }
    encoder.open_with(options)
}

fn card() -> Option<u32> {
    #[cfg(windows)]
    return crate::gpu::nvidia_card();
    #[cfg(not(windows))]
    None
}

/// Whether this NVENC session runs on a device of its own: only
/// [`open_on_direct3d`] gives it one.
pub(super) fn on_direct3d(encoder: &Encoder) -> bool {
    unsafe { !(*encoder.as_ptr()).hw_device_ctx.is_null() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resize_releases_the_old_session_before_retrying_a_full_card() {
        use super::super::Opening;
        use std::sync::Arc;
        let by = Instant::now() + SLOW;
        for limit in [1, 2] {
            let slot = Arc::new(());
            let previous = Arc::downgrade(&slot);
            let mut tries = 0;
            let opened = at_new_size(Some(slot), "h264_nvenc", by, |how| {
                tries += 1;
                if tries == 1 {
                    assert_eq!(how, Opening::Replacing(by));
                    assert!(previous.upgrade().is_some());
                    if limit == 1 {
                        return Err("no free session".into());
                    }
                } else {
                    assert_eq!(how, Opening::Probe(by));
                    assert!(previous.upgrade().is_none());
                }
                Ok(())
            });
            opened.unwrap();
            assert_eq!(tries, if limit == 1 { 2 } else { 1 });
            assert!(previous.upgrade().is_none());
        }
    }

    fn opens(way: &Direct3d, direct3d: Result<(), &str>, cuda: Result<(), &str>) -> String {
        match way.open(
            "h264_nvenc",
            || direct3d.map(|()| "Direct3D").map_err(String::from),
            || cuda.map(|()| "CUDA").map_err(String::from),
        ) {
            Ok(on) => on.to_string(),
            Err(error) => error,
        }
    }

    #[test]
    fn nvenc_opens_on_direct3d_and_stays_on_cuda_once_that_failed() {
        let way = Direct3d::new();
        assert_eq!(opens(&way, Ok(()), Ok(())), "Direct3D");
        assert_eq!(opens(&way, Err("no device"), Ok(())), "CUDA");
        // Not tried again, until Restart.
        assert_eq!(opens(&way, Ok(()), Ok(())), "CUDA");
        way.forget();
        assert_eq!(opens(&way, Ok(()), Ok(())), "Direct3D");
        // An open session that fails counts as well.
        way.session_failed("h264_nvenc", "device lost");
        assert_eq!(opens(&way, Ok(()), Ok(())), "CUDA");
    }

    #[test]
    fn nvenc_that_opens_nowhere_does_not_count_against_direct3d() {
        // As with too many sessions on the card.
        let way = Direct3d::new();
        assert_eq!(opens(&way, Err("busy"), Err("busy too")), "busy too");
        assert_eq!(opens(&way, Ok(()), Ok(())), "Direct3D");
    }

    #[test]
    fn while_a_call_hangs_on_direct3d_the_next_session_opens_on_cuda() {
        let way = Direct3d::new();
        let hangs = way.enter();
        assert_eq!(opens(&way, Ok(()), Ok(())), "CUDA");
        drop(hangs);
        assert_eq!(opens(&way, Ok(()), Ok(())), "Direct3D");
    }

    #[test]
    fn desktop_preset_changes_only_quality_on_direct3d() {
        use ffmpeg_next::{format::Pixel, Rational};
        let name = "h264_nvenc";
        for (size, rate) in [
            ((1920, 1080), Rational(60, 1)),
            ((2360, 1640), Rational(60_000, 1001)),
            ((2000, 2000), Rational(30, 1)),
        ] {
            let actual = session_options(name, Pixel::BGRA, size, rate, None);
            assert_eq!(actual.get("preset"), Some("p3"));
            for (key, value) in options(name).iter() {
                if key != "preset" {
                    assert_eq!(actual.get(key), Some(value), "{key}");
                }
            }
        }
    }

    #[test]
    fn fast_preset_for_other_paths_tight_frame_budgets_and_opt_out() {
        use ffmpeg_next::{format::Pixel, Rational};
        let h264 = "h264_nvenc";
        let size = (2360, 1640);
        let fps = Rational(60, 1);
        for (name, format, size, rate, preset) in [
            ("hevc_nvenc", Pixel::BGRA, size, fps, None),
            (h264, Pixel::YUV420P, size, fps, None),
            (h264, Pixel::BGRA, (2732, 2048), fps, None),
            (h264, Pixel::BGRA, size, Rational(120, 1), None),
            (h264, Pixel::BGRA, size, Rational(0, 1), None),
            (h264, Pixel::BGRA, size, Rational(60, 0), None),
            (h264, Pixel::BGRA, size, fps, Some("P1")),
        ] {
            let actual = session_options(name, format, size, rate, preset);
            assert_eq!(actual.get("preset"), Some("p1"));
        }
    }

    #[test]
    fn a_session_on_direct3d_holds_one_picture_and_the_references_it_uses() {
        for (name, references) in [("h264_nvenc", "3"), ("hevc_nvenc", "1")] {
            let options = options(name);
            assert_eq!(options.get("surfaces"), Some("1"));
            assert_eq!(options.get("dpb_size"), Some(references));
            // One input picture is enough only without a delay.
            assert_eq!(options.get("delay"), Some("0"));
            // The rest is as on CUDA.
            for (key, value) in super::super::encoder_options(name).iter() {
                assert_eq!(options.get(key), Some(value));
            }
        }
    }
}
