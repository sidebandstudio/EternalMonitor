//! Settings > Picture: Automatic, Sharper or Smoother. Each stands for a
//! frame rate and a quality limit, the same two numbers as under Advanced.
//! None changes how the bitrate adapts (`transport::abr`), and Sharper and
//! Smoother give way where a connection would look worse with them than with
//! Automatic, the app's default:
//!
//! - Sharper raises only the limit. A stream starts where Automatic's does
//!   and climbs while the connection keeps up. A step above Automatic's limit
//!   that fails costs a moment of lost picture and a lower bitrate after it,
//!   so it is tried once: the limit stays below it until the iPad connects
//!   again.
//! - Smoother doubles the frame rate at Automatic's limit. Twice as many
//!   pictures share what a slow connection carries, and each would be
//!   blurrier, so once the bitrate falls below that limit the stream goes on
//!   at Automatic's frame rate until the iPad connects again. Going back and
//!   forth would open the encoder again each time.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::control::DEFAULT_TARGET_FPS;

/// Automatic's quality limit, where every stream starts too.
const AUTOMATIC_BPS: u32 = 15_000_000;
/// A step up that fails does so within this time, as the bitrate controller
/// counts it. A drop later on is a connection that got worse.
const STEP_HOLDS: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Picture {
    Automatic,
    Sharper,
    Smoother,
}

impl Picture {
    pub fn fps(self) -> u32 {
        match self {
            Self::Automatic | Self::Sharper => DEFAULT_TARGET_FPS,
            Self::Smoother => 120,
        }
    }

    fn limit_bps(self) -> u32 {
        match self {
            Self::Automatic | Self::Smoother => AUTOMATIC_BPS,
            Self::Sharper => 30_000_000,
        }
    }

    pub fn limit_mbps(self) -> f32 {
        self.limit_bps() as f32 / 1_000_000.0
    }

    /// The choice in effect: the one `picked`, while its numbers are still
    /// the ones set, or Automatic for its numbers. None for someone's own.
    /// 120 fps or 30 Mbps set by hand is not Smoother or Sharper: it stays
    /// as set on any connection.
    pub fn of(picked: Option<Self>, fps: u32, limit_mbps: f32) -> Option<Self> {
        picked
            .into_iter()
            .chain([Self::Automatic])
            .find(|picture| picture.fps() == fps && picture.limit_mbps() == limit_mbps)
    }
}

/// The chosen picture and what the connected iPad's connection has shown it
/// can't carry.
#[derive(Debug, Default)]
pub struct LivePicture {
    chosen: Option<Picture>,
    bitrate_bps: u32,
    /// When the bitrate last rose, and from where.
    rose: Option<(Instant, u32)>,
    /// The bitrate has been below Automatic's limit in this session.
    slow: bool,
    /// The most this session's connection carried, once it failed at more.
    carried_bps: Option<u32>,
}

impl LivePicture {
    pub fn choose(&mut self, chosen: Option<Picture>) {
        if self.chosen != chosen {
            self.chosen = chosen;
            // The limit's own change moves the bitrate next.
            self.rose = None;
            self.carried_bps = None;
        }
    }

    /// The frame rate the PC offers for `fps`, the one set.
    pub fn fps(&self, fps: u32) -> u32 {
        if self.chosen == Some(Picture::Smoother) && self.slow {
            fps.min(DEFAULT_TARGET_FPS)
        } else {
            fps
        }
    }

    /// The bitrate's limit for `limit_bps`, the one set.
    pub fn limit_bps(&self, limit_bps: u32) -> u32 {
        match self.carried_bps {
            Some(carried) if self.chosen == Some(Picture::Sharper) => limit_bps.min(carried),
            _ => limit_bps,
        }
    }

    /// Sharper or Smoother is chosen, and this connection gets Automatic's
    /// picture instead.
    pub fn as_automatic(&self) -> bool {
        match self.chosen {
            Some(Picture::Sharper) => {
                self.bitrate_bps < AUTOMATIC_BPS || self.carried_bps == Some(AUTOMATIC_BPS)
            }
            Some(Picture::Smoother) => self.slow,
            _ => false,
        }
    }

    /// The bitrate adapted to `bitrate_bps`.
    pub(crate) fn adapted(&mut self, bitrate_bps: u32, now: Instant) {
        self.slow |= bitrate_bps < AUTOMATIC_BPS;
        if bitrate_bps > self.bitrate_bps {
            self.rose = Some((now, self.bitrate_bps));
        } else if let Some((at, from)) = self.rose.take() {
            if from >= AUTOMATIC_BPS && now.duration_since(at) < STEP_HOLDS {
                self.carried_bps = Some(from);
            }
        }
        self.bitrate_bps = bitrate_bps;
    }

    /// The stream started again at `bitrate_bps`, for the same iPad perhaps.
    pub(crate) fn stream_started(&mut self, bitrate_bps: u32) {
        self.bitrate_bps = bitrate_bps;
        self.rose = None;
    }

    /// An iPad connected: its connection is judged from here.
    pub(crate) fn ipad_connected(&mut self) {
        self.slow = self.bitrate_bps < AUTOMATIC_BPS;
        self.rose = None;
        self.carried_bps = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::SettingsFile;
    use crate::transport::abr::AbrController;
    use eternal_wire::v2::control::ReceiverReport;

    #[test]
    fn automatic_is_what_a_new_install_starts_with() {
        let fresh = SettingsFile::default();
        assert_eq!(
            Picture::of(fresh.picture, fresh.target_fps, fresh.bitrate_mbps),
            Some(Picture::Automatic)
        );
        assert_eq!(fresh.target_fps, Picture::Automatic.fps());
        assert_eq!(fresh.bitrate_mbps, Picture::Automatic.limit_mbps());
    }

    #[test]
    fn numbers_set_by_hand_are_nobodys_choice() {
        for (fps, limit) in [(120, 15.0), (60, 30.0), (30, 15.0), (60, 20.0), (90, 30.0)] {
            assert_eq!(Picture::of(None, fps, limit), None, "{fps} {limit}");
        }
        for picked in [Picture::Sharper, Picture::Smoother] {
            let (fps, limit) = (picked.fps(), picked.limit_mbps());
            assert_eq!(Picture::of(Some(picked), fps, limit), Some(picked));
            // An older version changed the numbers and kept the choice.
            assert_eq!(Picture::of(Some(picked), 90, limit), None);
            assert_eq!(
                Picture::of(Some(picked), 60, 15.0),
                Some(Picture::Automatic)
            );
        }
    }

    /// Ten minutes over WiFi that carries `capacity_bps`: the bitrate and
    /// frame rate at each report, twice a second.
    fn stream(picture: Picture, capacity_bps: u32) -> Vec<(u32, u32)> {
        let start = Instant::now();
        let mut abr = AbrController::new(picture.limit_bps(), true);
        let mut live = LivePicture::default();
        live.choose(Some(picture));
        live.stream_started(abr.current_bps());
        live.ipad_connected();
        let mut report = ReceiverReport::default();
        (1..1200)
            .map(|half_second| {
                let now = start + Duration::from_millis(500 * half_second);
                let sent = abr.current_bps() / 20_000;
                let arrived = sent.min(capacity_bps / 20_000);
                report.frags_received += arrived;
                report.frags_lost += sent - arrived;
                report.frames_complete += 30;
                report.highest_seq += 30;
                abr.set_ceiling(live.limit_bps(picture.limit_bps()));
                let decision = abr.on_report(&report, None, 30, now);
                if decision.changed {
                    live.adapted(decision.target_bps, now);
                }
                (abr.current_bps(), live.fps(picture.fps()))
            })
            .collect()
    }

    #[test]
    fn sharper_is_automatic_on_a_connection_that_cannot_carry_automatic() {
        for mbps in [2, 5, 7, 9, 11, 13, 14] {
            assert_eq!(
                stream(Picture::Sharper, mbps * 1_000_000),
                stream(Picture::Automatic, mbps * 1_000_000),
                "{mbps} Mbps"
            );
        }
    }

    #[test]
    fn sharper_tries_a_step_that_fails_only_once() {
        for (mbps, settles_at) in [(17, 15), (22, 20), (27, 25), (100, 30)] {
            let bitrates: Vec<u32> = stream(Picture::Sharper, mbps * 1_000_000)
                .into_iter()
                .map(|(bitrate, _)| bitrate / 1_000_000)
                .collect();
            let falls = bitrates.windows(2).filter(|w| w[1] < w[0]).count();
            assert_eq!(falls, usize::from(mbps < 30), "{mbps} Mbps");
            // Steady from the third minute on, and never below Automatic.
            assert!(
                bitrates[360..].iter().all(|&at| at == settles_at),
                "{mbps} Mbps"
            );
        }
    }

    #[test]
    fn smoother_gives_way_once_where_pictures_would_get_blurry() {
        for mbps in [2, 5, 9, 14] {
            let smoother = stream(Picture::Smoother, mbps * 1_000_000);
            let automatic = stream(Picture::Automatic, mbps * 1_000_000);
            for ((bitrate, fps), (same, _)) in smoother.iter().zip(&automatic) {
                assert_eq!(bitrate, same, "{mbps} Mbps");
                assert!(*fps == 60 || *bitrate == AUTOMATIC_BPS, "{mbps} Mbps");
            }
            // From 120 fps, which the slowest leave at the first report.
            let rates: Vec<u32> = [120]
                .into_iter()
                .chain(smoother.iter().map(|&(_, fps)| fps))
                .collect();
            let changes = rates.windows(2).filter(|w| w[0] != w[1]).count();
            assert_eq!(changes, 1, "{mbps} Mbps");
        }
        assert!(stream(Picture::Smoother, 40_000_000)
            .iter()
            .all(|&(_, fps)| fps == 120));
    }

    #[test]
    fn the_next_ipad_starts_over() {
        let now = Instant::now();
        let mut live = LivePicture::default();
        live.choose(Some(Picture::Smoother));
        live.stream_started(AUTOMATIC_BPS);
        live.adapted(12_000_000, now);
        live.adapted(AUTOMATIC_BPS, now + Duration::from_secs(20));
        assert_eq!(live.fps(120), 60);
        assert!(live.as_automatic());
        live.ipad_connected();
        assert_eq!(live.fps(120), 120);
        // The bitrate stays between sessions: still slow.
        live.adapted(12_000_000, now + Duration::from_secs(60));
        live.ipad_connected();
        assert_eq!(live.fps(120), 60);
    }

    #[test]
    fn numbers_set_by_hand_never_give_way() {
        let now = Instant::now();
        let mut live = LivePicture::default();
        live.stream_started(AUTOMATIC_BPS);
        live.adapted(20_000_000, now);
        live.adapted(12_000_000, now + Duration::from_secs(1));
        assert_eq!(live.fps(120), 120);
        assert_eq!(live.limit_bps(30_000_000), 30_000_000);
        assert!(!live.as_automatic());
    }

    #[test]
    fn choosing_sharper_again_does_not_count_the_way_down() {
        let now = Instant::now();
        let mut live = LivePicture::default();
        live.choose(Some(Picture::Sharper));
        live.stream_started(AUTOMATIC_BPS);
        live.adapted(20_000_000, now);
        live.choose(Some(Picture::Automatic));
        live.adapted(AUTOMATIC_BPS, now + Duration::from_secs(1));
        live.choose(Some(Picture::Sharper));
        assert_eq!(live.limit_bps(30_000_000), 30_000_000);
    }
}
