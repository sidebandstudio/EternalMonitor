//! Settings > Picture: Automatic, Sharper or Smoother. Each stands for a
//! frame rate and a quality limit, the same two numbers as under Advanced.
//! None changes how the bitrate adapts (`transport::abr`), and Sharper and
//! Smoother give way where the iPad would look worse with them than with
//! Automatic, the app's default:
//!
//! - Sharper raises only the limit. A stream starts where Automatic's does
//!   and climbs while the connection keeps up. A step above Automatic's limit
//!   that fails costs a moment of lost picture and a lower bitrate after it,
//!   so it is tried once: the limit stays below it until the iPad connects
//!   again.
//! - Smoother doubles the frame rate at Automatic's limit: twice as many
//!   pictures share the same data, and each is less sharp. That is only worth
//!   it while they come and the connection carries them. So the stream never
//!   plans for more than the captured screen shows, and it rests at
//!   Automatic's frame rate while the connection is too slow. While fewer
//!   pictures come (a film, a game, a wallpaper that moves), they share all
//!   the data between them, each at most what it has with Automatic. An
//!   encoder that only learns that by opening again rests at Automatic's frame
//!   rate instead, unless the PC is the reason again and can do with less work
//!   (`sharp_text`). Each rest ends by itself, and lasts longer than the one
//!   before, until Smoother held for some minutes.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::control::DEFAULT_TARGET_FPS;

/// Automatic's quality limit, where every stream starts too.
const AUTOMATIC_BPS: u32 = 15_000_000;
/// A step up that fails does so within this time, as the bitrate controller
/// counts it. A drop later on is a connection that got worse.
const STEP_HOLDS: Duration = Duration::from_secs(30);
/// One bad moment lowers the bitrate once. A connection that is too slow
/// lowers it again within this time, also after it climbed back in between.
const FALLS_AGAIN: Duration = Duration::from_secs(90);
/// Pictures further apart than this are a screen that stands still, or one
/// where someone types. Those of a film or a slow PC are closer.
const STILL: Duration = Duration::from_millis(100);
/// Movement this long without a break tells how many pictures come.
const JUDGED_OVER: Duration = Duration::from_secs(3);
/// So much of it is enough to see that a film or a wallpaper gave way to a
/// screen with [`MANY`] of the pictures offered, more than either ever has:
/// until then each has twice the data that the connection was judged for.
const MANY_AGAIN: Duration = Duration::from_millis(66);
pub(crate) const MANY: f64 = 0.75;
/// More pictures than planned for are seen within this time.
const MORE_SEEN: Duration = Duration::from_millis(500);
/// The plan covers what comes but for this much, a picture in half a second.
const PLAN_COVERS: f64 = 1.05;
/// Fewer pictures than planned for have to stay this long, at first the
/// time they are judged over. A plan undone within `PLAN_HOLDS` doubles it:
/// NVIDIA makes a keyframe at each change, and a game that wavers would show
/// one every few seconds. Far fewer are no waver but a film after a scroll,
/// which would lack the data all that time.
const FEWER_STAY_MOST: Duration = Duration::from_secs(24);
const PLAN_HOLDS: Duration = Duration::from_secs(120);
/// The first rest at Automatic's frame rate, and the longest.
const REST: Duration = Duration::from_secs(60);
const REST_MOST: Duration = Duration::from_secs(10 * 60);
/// After so much movement at Smoother's frame rate the next rest is a first
/// one again: a moment now and then is no PC that is too slow. A rest for the
/// connection lasts longer than its own time, until the bitrate is back, so a
/// connection that dips has to hold for longer, or the picture would change
/// back and forth.
const HELD: Duration = Duration::from_secs(2 * 60);
const CONNECTION_HELD: Duration = Duration::from_secs(3 * 60);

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

/// Why the iPad gets Automatic's picture, or close to it, with Sharper or
/// Smoother chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instead {
    Connection,
    /// The captured screen shows only this many pictures a second.
    Screen(u32),
    /// Far fewer pictures come than Smoother has room for.
    FewPictures,
}

/// Movement with too few pictures for Smoother.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Few {
    /// So many came to the encoder.
    pub pictures: u32,
    /// So many the second screen showed meanwhile.
    pub shown: u32,
    pub moving: Duration,
}

/// Smoother at Automatic's frame rate for a while.
#[derive(Debug, Default)]
struct Rest {
    since: Option<Instant>,
    lasts: Duration,
    /// How much movement went well since the last one.
    held: Duration,
}

impl Rest {
    /// Twice as long as the last one, unless it went well for `held` since.
    fn begin(&mut self, now: Instant, held: Duration) {
        if std::mem::take(&mut self.held) >= held {
            self.lasts = Duration::ZERO;
        }
        self.lasts = (self.lasts * 2).clamp(REST, REST_MOST);
        self.since = Some(now);
    }

    fn end_if_over(&mut self, now: Instant) {
        self.since = self
            .since
            .filter(|&since| now.saturating_duration_since(since) < self.lasts);
    }
}

/// How many pictures a second share the bitrate, with an encoder that follows
/// how many come: a few steps from half of those offered, so that not every
/// waver is a change.
#[derive(Debug, Default)]
struct Plan {
    /// None: all that are offered.
    fps: Option<u32>,
    /// How much movement the plan has held for.
    held: Duration,
    /// How long fewer have to stay (see [`FEWER_STAY_MOST`]).
    stay: Duration,
    /// Pictures over so much movement, in the last [`MANY_AGAIN`] and
    /// [`MORE_SEEN`].
    latest: (u32, Duration),
    came: (u32, Duration),
    /// How long a smaller plan would have done, and the largest that would.
    smaller: Option<(Duration, u32)>,
}

impl Plan {
    fn of(&self, offered: u32) -> u32 {
        self.fps.map_or(offered, |fps| fps.min(offered))
    }

    /// The smallest step that `per_second` pictures fit in.
    fn step(per_second: f64, offered: u32) -> u32 {
        (4..8)
            .map(|eighths| (offered * eighths / 8).max(DEFAULT_TARGET_FPS))
            .find(|&step| per_second <= f64::from(step) * PLAN_COVERS)
            .unwrap_or(offered)
    }

    /// Movement paused: what came before it says nothing about what follows.
    fn paused(&mut self) {
        self.latest = Default::default();
        self.came = Default::default();
    }

    fn change(&mut self, fps: u32, offered: u32) {
        self.fps = (fps < offered).then_some(fps);
        self.held = Duration::ZERO;
        self.smaller = None;
        self.paused();
    }

    /// One more picture, `gap` after the one before.
    fn picture(&mut self, gap: Duration, offered: u32) {
        self.held += gap;
        self.latest.0 += 1;
        self.latest.1 += gap;
        if self.latest.1 < MANY_AGAIN {
            return;
        }
        let (pictures, moving) = std::mem::take(&mut self.latest);
        let latest = f64::from(pictures) / moving.as_secs_f64();
        let planned = self.of(offered);
        let least = planned == Self::step(0.0, offered);
        if least && planned < offered && latest >= MANY * f64::from(offered) {
            self.change(offered, offered);
            return;
        }
        self.came.0 += pictures;
        self.came.1 += moving;
        if self.came.1 < MORE_SEEN {
            return;
        }
        let (pictures, moving) = std::mem::take(&mut self.came);
        let per_second = f64::from(pictures) / moving.as_secs_f64();
        let step = Self::step(per_second, offered);
        if step > planned {
            // It began in the middle: the next moment shows how many.
            if least && latest > 1.15 * per_second {
                return;
            }
            self.stay = if self.held < PLAN_HOLDS {
                (self.stay * 2).clamp(JUDGED_OVER * 2, FEWER_STAY_MOST)
            } else {
                JUDGED_OVER
            };
            self.change(step, offered);
        } else if step == planned {
            self.smaller = None;
        } else {
            // The first may have begun with more.
            let (lasted, most) = self.smaller.map_or((moving, 0), |(lasted, most)| {
                (lasted + moving, most.max(step))
            });
            let far_fewer = 3 * most <= 2 * planned;
            let stay = if self.held < PLAN_HOLDS && !far_fewer {
                self.stay.max(JUDGED_OVER)
            } else {
                JUDGED_OVER
            };
            if lasted >= stay {
                self.change(most, offered);
            } else {
                self.smaller = Some((lasted, most));
            }
        }
    }
}

/// The chosen picture and what the captured screen, this PC and the
/// connected iPad's connection have shown they can't do.
#[derive(Debug, Default)]
pub struct LivePicture {
    chosen: Option<Picture>,
    bitrate_bps: u32,
    /// When the bitrate last rose, and from where.
    rose: Option<(Instant, u32)>,
    /// When the bitrate last fell below Automatic's limit, or further.
    fell: Option<Instant>,
    /// The connection is too slow for Smoother. This rest counts from when
    /// the bitrate is back at Automatic's limit.
    slow: Rest,
    /// Too few pictures come for Smoother, and the encoder doesn't follow.
    few: Rest,
    /// The open encoder follows how many pictures come without a pause.
    follows: bool,
    /// The share of each picture, while the encoder follows.
    plan: Plan,
    /// The newest picture, and how many came over how much movement. `shown`:
    /// the screen's own count when it began.
    newest: Option<Instant>,
    came: Few,
    /// How many pictures a second the captured screen shows, 0 if unknown.
    screen_hz: u32,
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
            self.few = Rest::default();
            self.plan = Plan::default();
        }
    }

    /// Whether the open encoder follows how many pictures come.
    pub(crate) fn encoder_follows(&mut self, follows: bool) {
        if self.follows != follows {
            self.follows = follows;
            self.few = Rest::default();
            self.plan = Plan::default();
        }
    }

    /// How many pictures a second share the bitrate, of the `fps` offered.
    pub(crate) fn planned_fps(&self, fps: u32) -> u32 {
        self.plan.of(fps)
    }

    /// The frame rate the PC offers for `fps`, the one set.
    pub fn fps(&self, fps: u32) -> u32 {
        let resting = self.slow.since.is_some() || self.few.since.is_some();
        if self.chosen == Some(Picture::Smoother) && resting {
            fps.min(DEFAULT_TARGET_FPS)
        } else {
            self.most_fps(fps)
        }
    }

    /// [`Self::fps`] while Smoother doesn't rest.
    pub(crate) fn most_fps(&self, fps: u32) -> u32 {
        if self.chosen == Some(Picture::Smoother) {
            fps.min(self.screen_fps())
        } else {
            fps
        }
    }

    /// The most that Smoother makes of the captured screen: never less than
    /// Automatic. Windows says 119 for some screens with 120.
    fn screen_fps(&self) -> u32 {
        match self.screen_hz {
            0 | 115.. => Picture::Smoother.fps(),
            hz => hz.max(DEFAULT_TARGET_FPS),
        }
    }

    /// The bitrate's limit for `limit_bps`, the one set.
    pub fn limit_bps(&self, limit_bps: u32) -> u32 {
        match self.carried_bps {
            Some(carried) if self.chosen == Some(Picture::Sharper) => limit_bps.min(carried),
            _ => limit_bps,
        }
    }

    /// What keeps the chosen Sharper or Smoother from showing now.
    pub fn instead(&self) -> Option<Instead> {
        let slow = match self.chosen? {
            Picture::Automatic => return None,
            Picture::Sharper => {
                self.bitrate_bps < AUTOMATIC_BPS || self.carried_bps == Some(AUTOMATIC_BPS)
            }
            Picture::Smoother if self.screen_fps() < Picture::Smoother.fps() => {
                return Some(Instead::Screen(self.screen_hz));
            }
            Picture::Smoother => self.slow.since.is_some(),
        };
        if slow {
            Some(Instead::Connection)
        } else {
            self.few.since.map(|_| Instead::FewPictures)
        }
    }

    /// Capture started on a screen that shows `hz` pictures a second, 0 if
    /// Windows or macOS doesn't say.
    pub fn screen_shows(&mut self, hz: u32) {
        self.screen_hz = hz;
    }

    /// A new picture, taken `at`, goes to the encoder, of the `fps` offered.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn picture_came(&mut self, at: Instant, fps: u32) {
        self.picture_came_or(at, fps, 0, |_| false);
    }

    /// [`Self::picture_came`], with the screen's own count of its pictures.
    /// Smoother doesn't rest for too few where something else `gives_way`.
    pub(crate) fn picture_came_or(
        &mut self,
        at: Instant,
        fps: u32,
        shown: u32,
        gives_way: impl FnOnce(Few) -> bool,
    ) {
        let gap = self
            .newest
            .replace(at)
            .map(|newest| at.saturating_duration_since(newest));
        if self.chosen != Some(Picture::Smoother) || fps <= DEFAULT_TARGET_FPS {
            self.came = Default::default();
            self.plan.paused();
            return;
        }
        let Some(gap) = gap.filter(|&gap| gap <= STILL) else {
            self.came = Default::default();
            self.plan.paused();
            return;
        };
        self.slow.held += gap;
        if self.follows {
            self.plan.picture(gap, fps);
            return;
        }
        if self.came.pictures == 0 {
            self.came.shown = shown;
        }
        self.came.pictures += 1;
        self.came.moving += gap;
        if self.came.moving >= JUDGED_OVER {
            let mut came = std::mem::take(&mut self.came);
            came.shown = shown.wrapping_sub(came.shown);
            let enough = MANY * f64::from(fps) * came.moving.as_secs_f64();
            if f64::from(came.pictures) >= enough {
                self.few.held += came.moving;
            } else if !gives_way(came) {
                self.few.begin(at, HELD);
            }
        }
    }

    /// The iPad reported, about twice a second: a rest may be over.
    pub(crate) fn reported(&mut self, now: Instant) {
        if self.bitrate_bps < AUTOMATIC_BPS {
            if let Some(since) = self.slow.since.as_mut() {
                *since = now;
            }
        } else {
            self.slow.end_if_over(now);
        }
        self.few.end_if_over(now);
    }

    /// The bitrate adapted to `bitrate_bps`.
    pub(crate) fn adapted(&mut self, bitrate_bps: u32, now: Instant) {
        if bitrate_bps < self.bitrate_bps.min(AUTOMATIC_BPS) {
            let again = self
                .fell
                .replace(now)
                .is_some_and(|fell| now.saturating_duration_since(fell) < FALLS_AGAIN);
            if again && self.slow.since.is_none() {
                self.slow.begin(now, CONNECTION_HELD);
            }
        }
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

    /// An iPad connected: its connection is judged from here. The bitrate
    /// stays from the one before. Below Automatic's limit, Smoother waits
    /// only until it is back there.
    pub(crate) fn ipad_connected(&mut self, now: Instant) {
        self.slow = Rest {
            since: (self.bitrate_bps < AUTOMATIC_BPS).then_some(now),
            ..Default::default()
        };
        self.few = Rest::default();
        self.plan = Plan::default();
        self.fell = None;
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

    /// The real bitrate controller and a connection that carries so many
    /// Mbps, a report every half second.
    struct Sim {
        picture: Picture,
        abr: AbrController,
        live: LivePicture,
        report: ReceiverReport,
        now: Instant,
        tunnel_drops: u64,
    }

    impl Sim {
        fn new(picture: Picture) -> Self {
            let abr = AbrController::new(picture.limit_bps(), true);
            let mut live = LivePicture::default();
            live.choose(Some(picture));
            live.stream_started(abr.current_bps());
            Self {
                picture,
                abr,
                live,
                report: ReceiverReport::default(),
                now: Instant::now(),
                tunnel_drops: 0,
            }
        }

        fn connect(&mut self, usb: bool) {
            self.abr.new_session(usb.then_some(self.tunnel_drops));
            self.live.ipad_connected(self.now);
            self.report = ReceiverReport::default();
        }

        /// Bitrate and frame rate at each report. `carries` says how many
        /// Mbps in each second.
        fn run(
            &mut self,
            seconds: u32,
            usb: bool,
            carries: impl Fn(u32) -> u32,
        ) -> Vec<(u32, u32)> {
            (1..seconds * 2)
                .map(|half_second| {
                    // The screen moves all the time.
                    let fps = self.live.fps(self.picture.fps());
                    for number in 1..=fps / 2 {
                        let at = self.now + Duration::from_secs(1) * number / fps;
                        self.live.picture_came(at, fps);
                    }
                    self.now += Duration::from_millis(500);
                    let sent = self.abr.current_bps() / 20_000;
                    let arrived = sent.min(carries(half_second / 2) * 50);
                    self.report.frags_received += arrived;
                    if usb {
                        self.tunnel_drops += u64::from(arrived < sent);
                    } else {
                        self.report.frags_lost += sent - arrived;
                    }
                    self.report.frames_complete += 30;
                    self.report.highest_seq += 30;
                    self.live.reported(self.now);
                    self.abr
                        .set_ceiling(self.live.limit_bps(self.picture.limit_bps()));
                    let tunnel = usb.then_some(self.tunnel_drops);
                    let decision = self.abr.on_report(&self.report, tunnel, 30, self.now);
                    if decision.changed {
                        self.live.adapted(decision.target_bps, self.now);
                    }
                    (self.abr.current_bps(), self.live.fps(self.picture.fps()))
                })
                .collect()
        }
    }

    /// Ten minutes over WiFi that carries `capacity_bps`.
    fn stream(picture: Picture, capacity_bps: u32) -> Vec<(u32, u32)> {
        let mut sim = Sim::new(picture);
        sim.connect(false);
        sim.run(600, false, |_| capacity_bps / 1_000_000)
    }

    fn changes(rates: &[(u32, u32)]) -> usize {
        rates.windows(2).filter(|w| w[0].1 != w[1].1).count()
    }

    /// The seconds of `rates` at 120.
    fn smooth(rates: &[(u32, u32)]) -> usize {
        rates.iter().filter(|&&(_, fps)| fps == 120).count() / 2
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
    fn smoother_gives_way_on_a_connection_that_stays_too_slow() {
        for (mbps, within) in [(2, 5), (5, 5), (9, 5), (14, 60)] {
            let mut sim = Sim::new(Picture::Smoother);
            sim.connect(false);
            let hour = sim.run(3600, false, |_| mbps);
            assert!(smooth(&hour[..120]) <= within, "{mbps} Mbps: {hour:?}");
            // And comes back for a try that costs little, if at all.
            assert!(smooth(&hour) <= 90, "{mbps} Mbps: {}", smooth(&hour));
            assert!(changes(&hour) <= 13, "{mbps} Mbps: {}", changes(&hour));
        }
        let steady = stream(Picture::Smoother, 40_000_000);
        assert!(steady.iter().all(|&(_, fps)| fps == 120));
    }

    #[test]
    fn smoother_stays_through_one_bad_second_and_is_back_after_a_bad_minute() {
        let mut sim = Sim::new(Picture::Smoother);
        sim.connect(false);
        let hour = sim.run(3600, false, |second| if second == 600 { 5 } else { 100 });
        assert_eq!(changes(&hour), 0);

        let mut sim = Sim::new(Picture::Smoother);
        sim.connect(false);
        let bad = sim.run(60, false, |_| 5);
        assert_eq!(bad.last().unwrap().1, 60);
        assert_eq!(sim.live.instead(), Some(Instead::Connection));
        // Four steps up, then a minute at the full bitrate.
        let good = sim.run(3600, false, |_| 100);
        assert_eq!(changes(&good), 1);
        assert!(smooth(&good) > 3600 - 180, "{}", smooth(&good));
        assert_eq!(sim.live.instead(), None);
    }

    #[test]
    fn smoother_does_not_go_back_and_forth_on_a_connection_that_keeps_dipping() {
        for every in [30, 60, 120, 300] {
            let mut sim = Sim::new(Picture::Smoother);
            sim.connect(false);
            let hour = sim.run(3600, false, |second| {
                if second % every >= every - 4 {
                    5
                } else {
                    100
                }
            });
            let changes = changes(&hour);
            assert!(changes <= 13, "every {every} s: {changes}");
        }
    }

    /// One rest each time, and a short one.
    #[test]
    fn a_connection_that_falls_now_and_then_costs_smoother_little() {
        for (every, at_60) in [(420, 1100), (600, 750), (1800, 250)] {
            for (seconds, mbps) in [(4, 5), (20, 10), (60, 12)] {
                let mut sim = Sim::new(Picture::Smoother);
                sim.connect(false);
                let hour = sim.run(3600, false, |second| {
                    if second % every >= every - seconds {
                        mbps
                    } else {
                        100
                    }
                });
                let rests = 3600 - smooth(&hour);
                assert!(rests <= at_60, "every {every} s: {rests} s");
                // Once each time.
                assert!(changes(&hour) as u32 <= 2 * (3600 / every));
            }
        }
    }

    #[test]
    fn the_next_ipad_starts_over() {
        // Weak Wi-Fi, then a cable: the bitrate climbs from where it was, and
        // 120 comes with the last step.
        let mut sim = Sim::new(Picture::Smoother);
        sim.connect(false);
        let weak = sim.run(600, false, |_| 5);
        assert_eq!(weak.last(), Some(&(4_000_000, 60)));
        sim.connect(true);
        let cable = sim.run(600, true, |_| 300);
        assert_eq!(changes(&cable), 1);
        let full = cable
            .iter()
            .position(|&(bitrate, _)| bitrate == AUTOMATIC_BPS);
        let smooth = cable.iter().position(|&(_, fps)| fps == 120);
        assert_eq!(smooth, full.map(|at| at + 1), "with the next report");
        // Sharper forgets what the last connection carried.
        let mut sim = Sim::new(Picture::Sharper);
        sim.connect(false);
        sim.run(120, false, |_| 22);
        assert_eq!(sim.live.limit_bps(30_000_000), 20_000_000);
        sim.connect(false);
        assert_eq!(sim.live.limit_bps(30_000_000), 30_000_000);
    }

    #[test]
    fn a_dip_long_ago_does_not_keep_smoother_from_starting() {
        let mut sim = Sim::new(Picture::Automatic);
        sim.connect(false);
        sim.run(60, false, |_| 5);
        sim.run(600, false, |_| 100);
        sim.live.choose(Some(Picture::Smoother));
        assert_eq!(sim.live.fps(120), 120);
    }

    #[test]
    fn smoother_makes_no_more_pictures_than_the_screen_shows() {
        let mut live = LivePicture::default();
        live.choose(Some(Picture::Smoother));
        live.stream_started(AUTOMATIC_BPS);
        for (hz, fps) in [
            (0, 120),
            (60, 60),
            (30, 60),
            (75, 75),
            (119, 120),
            (144, 120),
        ] {
            live.screen_shows(hz);
            assert_eq!(live.fps(120), fps, "{hz} Hz");
            let instead = (fps < 120).then_some(Instead::Screen(hz));
            assert_eq!(live.instead(), instead, "{hz} Hz");
        }
        // Set by hand, 120 stays.
        live.screen_shows(60);
        live.choose(None);
        assert_eq!(live.fps(120), 120);
    }

    /// Pictures `per_second` for `seconds`, as the encoder takes them: no
    /// more than the frame rate offered.
    fn pictures(live: &mut LivePicture, now: &mut Instant, per_second: u32, seconds: u32) -> u32 {
        let end = *now + Duration::from_secs(seconds.into());
        let mut changes = 0;
        while *now < end {
            let fps = live.fps(120);
            *now += Duration::from_secs(1) / per_second.min(fps);
            live.picture_came(*now, fps);
            live.reported(*now);
            changes += u32::from(live.fps(120) != fps);
        }
        changes
    }

    #[test]
    fn smoother_rests_while_far_fewer_pictures_come() {
        for (per_second, rests) in [
            (120, false),
            (95, false),
            (85, true),
            (60, true),
            (24, true),
            (12, true),
        ] {
            let (mut live, mut now) = (LivePicture::default(), Instant::now());
            live.choose(Some(Picture::Smoother));
            live.stream_started(AUTOMATIC_BPS);
            pictures(&mut live, &mut now, per_second, 5);
            let instead = rests.then_some(Instead::FewPictures);
            assert_eq!(live.instead(), instead, "{per_second} pictures a second");
            assert_eq!(live.fps(120), if rests { 60 } else { 120 });
        }
    }

    #[test]
    fn smoother_tries_again_after_a_film_and_less_often_during_a_long_one() {
        let (mut live, mut now) = (LivePicture::default(), Instant::now());
        live.choose(Some(Picture::Smoother));
        live.stream_started(AUTOMATIC_BPS);
        let changes = pictures(&mut live, &mut now, 24, 2 * 3600);
        assert!(changes < 30, "{changes}");
        pictures(&mut live, &mut now, 120, REST_MOST.as_secs() as u32 + 1);
        assert_eq!(live.fps(120), 120);
        assert_eq!(pictures(&mut live, &mut now, 120, 600), 0);
    }

    /// Five bad seconds of a fast PC every so many: one rest each time, and a
    /// short one. Where they come too often for that, the rests get longer.
    #[test]
    fn a_dip_now_and_then_costs_smoother_a_short_rest() {
        for (every, rests, at_60) in [
            (1800, 2, 130),
            (600, 6, 400),
            (300, 12, 800),
            (240, 15, 1000),
            (180, 16, 1900),
            (120, 9, 3400),
        ] {
            let (mut live, start) = (LivePicture::default(), Instant::now());
            live.choose(Some(Picture::Smoother));
            live.stream_started(AUTOMATIC_BPS);
            let (mut now, mut resting, mut changes) = (start, 0, 0);
            for second in 0..3600 {
                resting += u32::from(live.fps(120) == 60);
                let bad = second % every >= every - 5;
                changes += pictures(&mut live, &mut now, if bad { 60 } else { 120 }, 1);
            }
            let seen = format!("every {every} s: {resting} s at 60, {changes} changes");
            assert!(resting <= at_60 && changes <= rests * 2, "{seen}");
        }
    }

    #[test]
    fn an_encoder_that_follows_never_costs_smoother_its_frame_rate() {
        let (mut live, mut now) = (LivePicture::default(), Instant::now());
        live.choose(Some(Picture::Smoother));
        live.stream_started(AUTOMATIC_BPS);
        live.encoder_follows(true);
        for per_second in [60, 24, 12] {
            // A wallpaper that moves, or a film: each picture gets
            // Automatic's data. Then someone scrolls.
            pictures(&mut live, &mut now, per_second, 5);
            assert_eq!((live.fps(120), live.planned_fps(120)), (120, 60));
            assert_eq!(live.instead(), None);
            let scrolls = now;
            while live.planned_fps(120) == 60 {
                now += Duration::from_secs(1) / 120;
                live.picture_came(now, 120);
            }
            assert!(now - scrolls <= Duration::from_millis(200), "{per_second}");
            pictures(&mut live, &mut now, 120, 5);
            assert_eq!(live.planned_fps(120), 120);
        }
        // A film whose pictures come unevenly is still a film.
        pictures(&mut live, &mut now, 60, 5);
        for number in 0..600 {
            now += Duration::from_millis(if number % 2 == 0 { 8 } else { 25 });
            live.picture_came(now, 120);
            assert_eq!(live.planned_fps(120), 60);
        }
        // Another encoder, which doesn't: it rests, as it always did.
        live.encoder_follows(false);
        pictures(&mut live, &mut now, 60, 5);
        assert_eq!((live.fps(120), live.planned_fps(60)), (60, 60));
        assert_eq!(live.instead(), Some(Instead::FewPictures));
        assert_eq!(live.most_fps(120), 120);
    }

    fn a_plan(live: &mut LivePicture) {
        live.choose(Some(Picture::Smoother));
        live.stream_started(AUTOMATIC_BPS);
        live.encoder_follows(true);
    }

    #[test]
    fn a_game_shares_the_data_among_the_pictures_it_shows() {
        for (per_second, planned) in [
            (24, 60),
            (60, 60),
            (62, 60),
            (70, 75),
            (85, 90),
            (100, 105),
            (120, 120),
        ] {
            let (mut live, mut now) = (LivePicture::default(), Instant::now());
            a_plan(&mut live);
            pictures(&mut live, &mut now, per_second, 5);
            assert_eq!(live.planned_fps(120), planned, "{per_second} come");
            // The same from below, after a film.
            pictures(&mut live, &mut now, 60, 60);
            assert_eq!(live.planned_fps(120), 60);
            // Many count as all at first.
            pictures(&mut live, &mut now, per_second, 5);
            assert_eq!(live.planned_fps(120), planned, "{per_second} come after");
            assert_eq!(live.fps(120), 120);
        }
    }

    /// Games whose pictures come unevenly on a 120 Hz screen: what goes out
    /// stays at the limit, and the plan doesn't swing with them.
    #[test]
    fn a_game_that_wavers_neither_swings_nor_exceeds_the_limit() {
        // How many a second, and how far and in what time that wavers.
        for (middle, far, over) in [
            (85.0, 0.0, 1.0),
            (85.0, 5.0, 7.0),
            (85.0, 20.0, 6.0),
            (85.0, 20.0, 20.0),
            (100.0, 10.0, 10.0),
            (110.0, 0.0, 1.0),
        ] {
            let (mut live, start) = (LivePicture::default(), Instant::now());
            a_plan(&mut live);
            let (mut done, mut slot, mut random) = (0.0f64, 0u32, 1u32);
            let (mut changes, mut most) = (0, 0.0f64);
            for second in 1..=300 {
                let mut share = 0.0;
                while f64::from(slot) < f64::from(second) * 120.0 {
                    random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let uneven = 0.8 + 0.4 * f64::from(random >> 16) / 65_536.0;
                    let wave = (done * std::f64::consts::TAU / over).sin();
                    done += uneven / (middle + far * wave);
                    slot = (slot + 1).max((done * 120.0).ceil() as u32);
                    done = done.max(f64::from(slot - 1) / 120.0);
                    let planned = live.planned_fps(120);
                    live.picture_came(start + Duration::from_secs(slot.into()) / 120, 120);
                    changes += u32::from(live.planned_fps(120) != planned);
                    share += 1.0 / f64::from(live.planned_fps(120));
                }
                if second > 10 {
                    most = most.max(share);
                }
            }
            assert!(
                changes <= 15,
                "{middle} {far} {over}: {changes} in 5 minutes"
            );
            assert!(most <= 1.2, "{middle} {far} {over}: {most} of the limit");
        }
    }

    #[test]
    fn a_film_has_its_data_back_soon_after_a_scroll() {
        for scroll in [85, 105, 110, 120] {
            let (mut live, mut now) = (LivePicture::default(), Instant::now());
            a_plan(&mut live);
            pictures(&mut live, &mut now, 60, 5);
            let (mut film, mut enough) = (0, 0);
            for _ in 0..30 {
                let mut share = 0.0;
                for _ in 0..scroll {
                    now += Duration::from_secs(1) / scroll;
                    live.picture_came(now, 120);
                    share += 1.0 / f64::from(live.planned_fps(120));
                }
                assert!(share <= 1.25, "{scroll}: {share} of the limit");
                for _ in 0..19 {
                    pictures(&mut live, &mut now, 60, 1);
                    film += 1;
                    enough += u32::from(live.planned_fps(120) == 60);
                }
            }
            assert!(enough * 10 >= film * 6, "{scroll}: {enough} of {film} s");
        }
    }

    #[test]
    fn after_two_steady_minutes_a_game_is_not_held_for_wavering() {
        let (mut live, mut now) = (LivePicture::default(), Instant::now());
        a_plan(&mut live);
        for _ in 0..5 {
            pictures(&mut live, &mut now, 100, 1);
            pictures(&mut live, &mut now, 70, 30);
        }
        pictures(&mut live, &mut now, 100, 1);
        pictures(&mut live, &mut now, 70, 5);
        assert_eq!(live.planned_fps(120), 105, "it wavers");
        pictures(&mut live, &mut now, 70, 150);
        pictures(&mut live, &mut now, 100, 1);
        assert_eq!(live.planned_fps(120), 105);
        pictures(&mut live, &mut now, 70, 5);
        assert_eq!(live.planned_fps(120), 75);
    }

    #[test]
    fn a_plan_ends_with_the_choice_the_ipad_and_the_encoder() {
        let ends: [fn(&mut LivePicture); 3] = [
            |live| {
                live.choose(Some(Picture::Automatic));
            },
            |live| live.ipad_connected(Instant::now()),
            |live| live.encoder_follows(false),
        ];
        for end in ends {
            let (mut live, mut now) = (LivePicture::default(), Instant::now());
            a_plan(&mut live);
            pictures(&mut live, &mut now, 60, 5);
            assert_eq!(live.planned_fps(120), 60);
            end(&mut live);
            assert_eq!(live.planned_fps(120), 120);
        }
    }

    #[test]
    fn a_screen_that_stands_still_is_not_a_slow_one() {
        let (mut live, mut now) = (LivePicture::default(), Instant::now());
        live.choose(Some(Picture::Smoother));
        live.stream_started(AUTOMATIC_BPS);
        // Typing and a blinking cursor, with a scroll now and then.
        for _ in 0..200 {
            assert_eq!(pictures(&mut live, &mut now, 8, 5), 0);
            assert_eq!(pictures(&mut live, &mut now, 15, 2), 0);
            assert_eq!(pictures(&mut live, &mut now, 2, 1), 0);
            assert_eq!(pictures(&mut live, &mut now, 120, 1), 0);
        }
        assert_eq!(live.instead(), None);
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
        assert_eq!(live.instead(), None);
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
