//! Which graphics card AMF opens on.
//!
//! On its own, FFmpeg opens AMF on the card Windows lists first, which is
//! the one that shows the main screen. A PC can have two AMD cards with a
//! driver each: a Radeon and the graphics part of a Ryzen. Once this process
//! has used one of them, AMF can refuse the other ("codec not supported",
//! error 30; RX 7600S and Radeon 680M, December 2026). Pictures come from
//! ordinary memory, so the other card encodes them as well.

use std::fmt::Display;
use std::time::Duration;

use ffmpeg_next::codec::encoder::video::{Encoder, Video};
use parking_lot::Mutex;
use tracing::warn;

pub(super) static CARDS: Cards = Cards::new();

/// An AMD card: its place in Windows' list, and its PCI device ID, which
/// stays when that place changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AmdCard {
    pub(crate) index: u32,
    pub(crate) device_id: u32,
}

/// The card AMF opened on after the first one refused, by device ID. Later
/// sessions open there at once. Kept until Restart.
pub(super) struct Cards {
    preferred: Mutex<Option<u32>>,
    without_wait: Mutex<Vec<Mode>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Mode {
    device_id: Option<u32>,
    hevc: bool,
}

/// FFmpeg 7.1.1's amfenc.c asks for output once per picture. Without new
/// input it returns EAGAIN before QueryOutput, even if the picture is ready.
/// AMF's low latency HQ usage lets QueryOutput sleep until output (up to
/// 50 ms). Keep speed, the ordinary low latency motion and quantization
/// settings, and the driver's own rate control buffer.
fn wait_for_output(name: &str, options: &mut ffmpeg_next::Dictionary<'_>) {
    options.set("usage", "lowlatency_high_quality");
    options.set("high_motion_quality_boost_enable", "0");
    options.set("vbaq", "0");
    if name == "h264_amf" {
        // Restore lowlatency's gradual intra refresh. HQ turns it off.
        options.set("intra_refresh_mb", "255");
        // Keep the old rate ceiling on fast motion at lower bitrates.
        options.set("frame_skipping", "1");
    }
}

pub(super) struct OutputWait {
    mode: Mode,
    behind: Duration,
}

impl OutputWait {
    #[cfg(test)]
    pub(super) fn for_test() -> Self {
        Self {
            mode: Mode {
                device_id: Some(u32::MAX),
                hevc: false,
            },
            behind: Duration::ZERO,
        }
    }

    /// Ignore occasional slow pictures. If conversion and the driver together
    /// lose two pictures, let submissions overlap encoding again.
    pub(super) fn too_slow(&mut self, busy: Duration, budget: Duration) -> bool {
        self.behind = (self.behind + busy).saturating_sub(budget);
        self.behind >= 2 * budget
    }

    pub(super) fn disable(&self) {
        CARDS.disable(self.mode);
    }
}

impl Cards {
    const fn new() -> Self {
        Self {
            preferred: Mutex::new(None),
            without_wait: Mutex::new(Vec::new()),
        }
    }

    /// The user clicked Restart, maybe after a driver update.
    pub(super) fn forget(&self) {
        *self.preferred.lock() = None;
        self.without_wait.lock().clear();
    }

    fn disable(&self, mode: Mode) {
        let mut disabled = self.without_wait.lock();
        if !disabled.contains(&mode) {
            disabled.push(mode);
        }
    }

    fn mode(&self, name: &str, device_id: Option<u32>, encoder: &Video) -> Option<Mode> {
        // On a busy card 120 Hz, or a full iPad picture at 60 Hz, needs
        // overlapping submissions. Stay within the pixel rate of 1080p60.
        let fps = encoder.frame_rate();
        if fps.numerator() <= 0 || fps.denominator() <= 0 {
            return None;
        }
        let fps = (fps.numerator() as u64).div_ceil(fps.denominator() as u64);
        let pixels = u64::from(encoder.width()) * u64::from(encoder.height());
        if fps > 60 || pixels > 2420 * 1668 || pixels * fps > 1920 * 1080 * 60 {
            return None;
        }
        let mode = Mode {
            device_id,
            hevc: name == "hevc_amf",
        };
        (!self.without_wait.lock().contains(&mode)).then_some(mode)
    }

    pub(super) fn output_wait(&self, name: &str, encoder: &Encoder) -> Option<OutputWait> {
        if !cfg!(windows) || !name.ends_with("_amf") {
            return None;
        }
        let device_id = *self.preferred.lock();
        Some(OutputWait {
            mode: self.mode(name, device_id, encoder)?,
            behind: Duration::ZERO,
        })
    }

    /// Retry on this same card, with a fresh context, before considering
    /// another card or the processor. Never hold a lock over a driver call.
    fn try_mode<T, E>(
        &self,
        mode: Option<Mode>,
        mut open: impl FnMut(bool) -> Result<T, E>,
    ) -> Result<T, E> {
        if let Some(mode) = mode {
            if let Ok(session) = open(true) {
                return Ok(session);
            }
            self.disable(mode);
        }
        open(false)
    }

    /// `open` on the first card (`None`), or, where that fails, on one of
    /// the PC's AMD `cards`, if it has several. The first card's error is
    /// returned when none opens.
    fn open<T, E: Display>(
        &self,
        encoder: &str,
        cards: impl Fn() -> Vec<AmdCard>,
        mut open: impl FnMut(Option<AmdCard>) -> Result<T, E>,
    ) -> Result<T, E> {
        let known = *self.preferred.lock();
        if let Some(known) = known {
            let card = cards().into_iter().find(|card| card.device_id == known);
            if let Some(Ok(session)) = card.map(|card| open(Some(card))) {
                return Ok(session);
            }
            *self.preferred.lock() = None;
        }
        let error = match open(None) {
            Ok(session) => return Ok(session),
            Err(error) => error,
        };
        let cards = cards();
        if cards.len() > 1 {
            for card in cards {
                if let Ok(session) = open(Some(card)) {
                    *self.preferred.lock() = Some(card.device_id);
                    warn!(encoder, %error, card = card.index,
                        "AMF did not open on the first graphics card; it runs on this one until Restart");
                    return Ok(session);
                }
            }
        }
        Err(error)
    }
}

/// Opens AMF on the first card, or on the PC's other AMD card.
pub(super) fn open(
    name: &str,
    context: &impl super::NewContext,
) -> Result<Encoder, ffmpeg_next::Error> {
    CARDS.open(name, cards, |card| {
        let first = context()?;
        let mode = CARDS.mode(name, card.map(|c| c.device_id), &first);
        let mut first = Some(first);
        CARDS.try_mode(mode, |wait| {
            let encoder = first.take().map_or_else(context, Ok)?;
            let mut options = super::open_options(name, &encoder);
            if wait {
                wait_for_output(name, &mut options);
            }
            match card {
                None => encoder.open_with(options),
                Some(card) => crate::diagnostics::while_probing(|| {
                    super::nvenc::open_on_direct3d(encoder, options, Some(card.index))
                }),
            }
        })
    })
}

fn cards() -> Vec<AmdCard> {
    #[cfg(windows)]
    return crate::gpu::amd_cards();
    #[cfg(not(windows))]
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RADEON: AmdCard = AmdCard {
        index: 1,
        device_id: 0x7480,
    };
    const RYZEN: AmdCard = AmdCard {
        index: 0,
        device_id: 0x1681,
    };

    fn video(w: u32, h: u32, fps: i32) -> Video {
        ffmpeg_next::init().unwrap();
        let mut encoder = ffmpeg_next::codec::Context::new()
            .encoder()
            .video()
            .unwrap();
        encoder.set_width(w);
        encoder.set_height(h);
        encoder.set_frame_rate(Some((fps, 1)));
        encoder
    }

    #[test]
    fn waiting_keeps_the_ipad_stream_options() {
        let encoder = video(2420, 1668, 30);
        for name in ["h264_amf", "hevc_amf"] {
            let mut options = super::super::open_options(name, &encoder);
            wait_for_output(name, &mut options);
            assert_eq!(options.get("usage"), Some("lowlatency_high_quality"));
            assert_eq!(options.get("bufsize"), None);
            assert_eq!(options.get("high_motion_quality_boost_enable"), Some("0"));
            assert_eq!(options.get("vbaq"), Some("0"));
            let refresh = (name == "h264_amf").then_some("255");
            assert_eq!(options.get("intra_refresh_mb"), refresh);
            let skips = (name == "h264_amf").then_some("1");
            assert_eq!(options.get("frame_skipping"), skips);
            for (key, value) in super::super::open_options(name, &encoder).iter() {
                if key != "usage" {
                    assert_eq!(options.get(key), Some(value), "{name} {key}");
                }
            }
        }
    }

    #[test]
    fn keep_submissions_overlapping_for_fast_or_large_streams() {
        let cards = Cards::new();
        for (w, h, fps, wait) in [
            (1920, 1080, 60, true),
            (1668, 2420, 30, true),
            (1668, 2420, 60, false),
            (1922, 1080, 60, false),
            (1920, 1080, 120, false),
            (2420, 1668, 120, false),
            (2752, 2064, 60, false),
            (1920, 1080, 0, false),
        ] {
            let mode = cards.mode("hevc_amf", None, &video(w, h, fps));
            assert_eq!(mode.is_some(), wait);
        }
    }

    #[test]
    fn a_refusal_uses_the_old_settings_on_the_same_card_until_restart() {
        let cards = Cards::new();
        let encoder = video(1920, 1080, 60);
        let h264 = || cards.mode("h264_amf", Some(RADEON.device_id), &encoder);
        let mut tried = Vec::new();
        for _ in 0..2 {
            let result = cards.try_mode(h264(), |wait| {
                tried.push(wait);
                if wait {
                    Err("unknown usage")
                } else {
                    Ok(())
                }
            });
            assert_eq!(result, Ok(()));
        }
        assert_eq!(tried, [true, false, false]);
        assert!(cards
            .mode("h264_amf", Some(RYZEN.device_id), &encoder)
            .is_some());
        assert!(cards
            .mode("hevc_amf", Some(RADEON.device_id), &encoder)
            .is_some());
        cards.forget();
        assert_eq!(cards.try_mode(h264(), Ok::<_, ()>), Ok(true));
    }

    #[test]
    fn sustained_work_over_budget_returns_to_overlapping_submissions() {
        let mut wait = OutputWait::for_test();
        let budget = Duration::from_millis(16);
        for _ in 0..20 {
            assert!(!wait.too_slow(Duration::from_millis(19), budget));
            assert!(!wait.too_slow(Duration::from_millis(12), budget));
        }
        for _ in 0..3 {
            assert!(!wait.too_slow(Duration::from_millis(24), budget));
        }
        assert!(wait.too_slow(Duration::from_millis(24), budget));
    }

    /// Opens with `works` saying which cards take a session: what opened,
    /// and the cards tried in order.
    fn opens(
        way: &Cards,
        cards: &[AmdCard],
        works: &[Option<u32>],
    ) -> (Result<Option<u32>, String>, Vec<Option<u32>>) {
        let mut tried = Vec::new();
        let opened = way.open(
            "h264_amf",
            || cards.to_vec(),
            |card| {
                let card = card.map(|c| c.index);
                tried.push(card);
                works
                    .contains(&card)
                    .then_some(card)
                    .ok_or(format!("{card:?} refused"))
            },
        );
        (opened, tried)
    }

    #[test]
    fn a_card_that_encodes_is_the_only_one_tried() {
        let both = [RADEON, RYZEN];
        assert_eq!(
            opens(&Cards::new(), &both, &[None, Some(1)]),
            (Ok(None), vec![None])
        );
    }

    #[test]
    fn a_first_card_that_refuses_leaves_encoding_to_the_other_until_restart() {
        let way = Cards::new();
        let both = [RADEON, RYZEN];
        assert_eq!(
            opens(&way, &both, &[Some(1)]),
            (Ok(Some(1)), vec![None, Some(1)])
        );
        // The next session goes there at once, also at its new place.
        let moved = [AmdCard { index: 2, ..RADEON }, RYZEN];
        assert_eq!(
            opens(&way, &moved, &[Some(2)]),
            (Ok(Some(2)), vec![Some(2)])
        );
        way.forget();
        assert_eq!(opens(&way, &both, &[None]), (Ok(None), vec![None]));
    }

    #[test]
    fn a_card_that_went_away_leaves_encoding_to_the_first_again() {
        let way = Cards::new();
        assert!(opens(&way, &[RADEON, RYZEN], &[Some(1)]).0.is_ok());
        assert_eq!(opens(&way, &[RYZEN], &[None]), (Ok(None), vec![None]));
        // It is forgotten, too.
        assert_eq!(opens(&way, &[RADEON], &[None]), (Ok(None), vec![None]));
    }

    #[test]
    fn a_pc_without_another_amd_card_fails_as_before() {
        assert_eq!(
            opens(&Cards::new(), &[RADEON], &[]),
            (Err("None refused".into()), vec![None])
        );
        // Two cards that both refuse: the first card's error.
        assert_eq!(
            opens(&Cards::new(), &[RADEON, RYZEN], &[]).0,
            Err("None refused".into())
        );
    }
}
