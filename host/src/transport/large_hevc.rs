//! Whether an iPad shows the HEVC picture of a screen too large for H.264 on
//! the graphics card (see `encoder::too_large_for_h264`).
//!
//! Every iPad says it decodes HEVC, not up to which size, so the PC reads it
//! from what each iPad since 0.3.0 sends anyway. Its reports count the frames
//! that arrived whole, decoded or not, and say how fast and how late it
//! decoded, which stays 0 until it has decoded one. One that doesn't show the
//! picture gets H.264 from the processor instead, in time for its first try:
//! it gives up after 10 s without a picture. One that shows it and then stops
//! gets H.264 the second time: it reconnects after 5 s of that.
//!
//! Only a keyframe known to have arrived whole counts against an iPad. On a
//! slow network the picture is missing for another reason.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eternal_wire::v2::control::{KeyframeReason, ReceiverReport};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tracing::warn;

/// How long an iPad may take to decode the first keyframe that arrived. Its
/// decoder opens in this time too.
const DECODE_WITHIN: Duration = Duration::from_secs(3);
/// Reports in that time that say nothing was decoded, and frames that
/// arrived in it. A still desktop sends one every 750 ms.
const SILENT_REPORTS: u32 = 3;
const FRAMES_AFTER: u32 = 2;
/// Requests for another keyframe that say the same sooner, and since when.
const ASKS: u32 = 3;
const ASKS_AFTER: Duration = Duration::from_secs(1);
/// An iPad that leaves after this long without a picture had none.
const LEFT_AFTER: Duration = Duration::from_secs(2);
/// One that decoded nothing for this long as it leaves had stopped showing
/// the picture. The rate covers a second, so of the 5 s it waits about 4 show.
const STOPPED_AFTER: Duration = Duration::from_secs(3);
/// After another picture, or a loss, what was decoded before it still shows
/// in reports for a second.
const SETTLE: Duration = Duration::from_millis(1500);
/// Keyframes sent since the last report. An iPad asks for two a second.
const KEYFRAMES_KEPT: usize = 32;

/// Follows one session.
#[derive(Default)]
pub(super) struct Watch {
    epoch: Option<u32>,
    last: ReceiverReport,
    /// The last report with no frame still arriving.
    settled: ReceiverReport,
    /// Another picture went to the session: its decoding is no sign that
    /// this one is shown.
    sent_other: bool,
    run: Option<Run>,
    /// The client doesn't show such a picture of this many pixels or more.
    refused_from: Option<u32>,
}

/// One size streaming as HEVC.
struct Run {
    size: (u32, u32),
    started: Instant,
    after_another: bool,
    /// Keyframes sent, until one is known to have arrived.
    keyframes: VecDeque<u32>,
    arrived: Option<Arrived>,
    shown: bool,
    /// When a frame was last lost, once it is shown.
    lost: Option<Instant>,
}

/// Since a report showed that a keyframe arrived whole. Once the picture is
/// shown: since the last report of decoding, with no frame lost.
struct Arrived {
    /// From when a picture is missed.
    from: Instant,
    frames_complete: u32,
    last_report: Instant,
    reports: u32,
    asks: u32,
}

impl Arrived {
    fn new(from: Instant, report: &ReceiverReport, now: Instant) -> Self {
        Self {
            from,
            frames_complete: report.frames_complete,
            last_report: now,
            reports: 0,
            asks: 0,
        }
    }

    /// Reports and frames enough to say that nothing is decoded.
    fn silent(&self, last: &ReceiverReport) -> bool {
        let since = last.frames_complete.wrapping_sub(self.frames_complete);
        self.reports >= SILENT_REPORTS && since >= FRAMES_AFTER
    }
}

impl Watch {
    /// For a client that doesn't show such a picture of `refused_from` pixels
    /// or more ([`Refusals::limit`]).
    pub fn new(refused_from: Option<u32>) -> Self {
        Self {
            refused_from,
            ..Self::default()
        }
    }

    pub fn refused(&self, size: (u32, u32)) -> bool {
        self.refused_from.is_some_and(|from| pixels(size) >= from)
    }

    /// False if it was refused already.
    pub fn refuse(&mut self, pixels: u32) -> bool {
        let new = self.refused_from.is_none_or(|from| pixels < from);
        if new {
            self.refused_from = Some(pixels);
        }
        new
    }

    pub fn allow(&mut self) {
        self.refused_from = None;
    }

    /// A keyframe goes out as frame `seq` of `epoch`; `size` is that of a
    /// screen streaming as HEVC because of it, None for any other picture.
    pub fn keyframe_sent(
        &mut self,
        (epoch, seq): (u32, u32),
        size: Option<(u32, u32)>,
        now: Instant,
    ) {
        if self.epoch.replace(epoch) != Some(epoch) {
            // The client counts from here: every epoch, and every session,
            // starts with a keyframe.
            self.last = ReceiverReport {
                stream_epoch: epoch,
                highest_seq: seq.wrapping_sub(1),
                ..ReceiverReport::default()
            };
            self.settled = self.last;
            if let Some(run) = self.run.as_mut() {
                run.keyframes.clear();
                run.arrived = None;
            }
        }
        let Some(size) = size else {
            self.sent_other = true;
            self.run = None;
            return;
        };
        if self.run.as_ref().is_some_and(|run| run.size != size) {
            self.sent_other = true;
            self.run = None;
        }
        let after_another = self.sent_other;
        let run = self.run.get_or_insert_with(|| Run {
            size,
            started: now,
            after_another,
            keyframes: VecDeque::new(),
            arrived: None,
            shown: false,
            lost: None,
        });
        if run.arrived.is_none() {
            if run.keyframes.len() == KEYFRAMES_KEPT {
                run.keyframes.pop_front();
            }
            run.keyframes.push_back(seq);
        }
    }

    /// The client reported. The picture's pixels once it is clear that the
    /// client doesn't show it.
    pub fn reported(&mut self, report: &ReceiverReport, now: Instant) -> Option<u32> {
        // One of another stream, or overtaken by the last.
        if self.epoch != Some(report.stream_epoch)
            || is_after(self.last.highest_seq, report.highest_seq)
        {
            return None;
        }
        self.last = *report;
        // A keyframe takes a while to arrive: a report can fall in between.
        let before = self.settled;
        if report.assembler_depth == 0 {
            self.settled = *report;
        }
        let run = self.run.as_mut()?;
        if run.shown {
            run.follow(&before, report, now);
            return None;
        }
        // The latency stays from the last frame decoded, so after another
        // picture only the rate counts.
        run.shown = if run.after_another {
            report.decode_fps_x10 > 0 && now >= run.started + SETTLE
        } else {
            report.decode_fps_x10 > 0 || report.e2e_latency_ms_x10 > 0
        };
        if run.shown {
            run.arrived = Some(Arrived::new(now, report, now));
            run.follow(&before, report, now);
            return None;
        }
        if let Some(arrived) = run.arrived.as_mut() {
            arrived.last_report = now;
            arrived.reports += u32::from(now >= arrived.from);
        } else if run.keyframe_arrived(&before, report) {
            let from = if run.after_another {
                now.max(run.started + SETTLE)
            } else {
                now
            };
            run.arrived = Some(Arrived::new(from, report, now));
        }
        self.shows_nothing(now)
    }

    /// The client asked for a keyframe. As for [`Self::reported`].
    pub fn asked(&mut self, reason: KeyframeReason, now: Instant) -> Option<u32> {
        // The other reasons are frames that didn't arrive.
        if !matches!(reason, KeyframeReason::DecodeError | KeyframeReason::Resume) {
            return None;
        }
        if let Some(arrived) = self.run.as_mut().and_then(|run| run.arrived.as_mut()) {
            arrived.asks += 1;
        }
        self.shows_nothing(now)
    }

    /// As the session ends: whether the client was there long enough to show
    /// a picture that arrived, and didn't.
    pub fn left_without_a_picture(&self) -> bool {
        self.missing()
            .is_some_and(|arrived| arrived.last_report >= arrived.from + LEFT_AFTER)
    }

    /// As the session ends: whether the client had shown the picture and
    /// then decoded nothing for a while, though every frame arrived.
    pub fn stopped_showing(&self) -> bool {
        self.run
            .as_ref()
            .filter(|run| run.shown)
            .and_then(|run| run.arrived.as_ref())
            .is_some_and(|arrived| {
                arrived.last_report >= arrived.from + STOPPED_AFTER && arrived.silent(&self.last)
            })
    }

    /// The pixels of such a picture, while one streams.
    pub fn streaming(&self) -> Option<u32> {
        self.run.as_ref().map(|run| pixels(run.size))
    }

    fn missing(&self) -> Option<&Arrived> {
        self.run
            .as_ref()
            .filter(|run| !run.shown)
            .and_then(|run| run.arrived.as_ref())
    }

    fn shows_nothing(&self, now: Instant) -> Option<u32> {
        let arrived = self.missing()?;
        let undecoded = now >= arrived.from + DECODE_WITHIN && arrived.silent(&self.last);
        let asks = now >= arrived.from + ASKS_AFTER && arrived.reports > 0 && arrived.asks >= ASKS;
        self.streaming().filter(|_| undecoded || asks)
    }
}

impl Run {
    /// Follows a picture that is shown, to see whether it stops. After a
    /// loss nothing is decoded until the next keyframe: that is the network,
    /// so it starts over from there.
    fn follow(&mut self, before: &ReceiverReport, report: &ReceiverReport, now: Instant) {
        if any_lost(before, report) {
            self.lost = Some(now);
            self.arrived = None;
        }
        let decoding = report.decode_fps_x10 > 0
            && (self.arrived.is_some() || self.lost.is_none_or(|lost| now >= lost + SETTLE));
        if decoding || self.arrived.is_none() && self.keyframe_arrived(before, report) {
            self.arrived = Some(Arrived::new(now, report, now));
        } else if let Some(arrived) = self.arrived.as_mut() {
            arrived.last_report = now;
            arrived.reports += 1;
        }
    }

    /// Whether a keyframe is among the frames after `before` and up to
    /// `report`, and every one of those arrived whole.
    fn keyframe_arrived(&mut self, before: &ReceiverReport, report: &ReceiverReport) -> bool {
        if report.assembler_depth > 0 {
            return false;
        }
        let among = self
            .keyframes
            .iter()
            .any(|&seq| is_after(seq, before.highest_seq) && !is_after(seq, report.highest_seq));
        self.keyframes
            .retain(|&seq| is_after(seq, report.highest_seq));
        among && !any_lost(before, report)
    }
}

/// Whether a frame after `before`, with none still arriving then, and up to
/// `report` was lost. `highest_seq` counts a frame from its first packet, so
/// one that isn't whole shows as a difference.
fn any_lost(before: &ReceiverReport, report: &ReceiverReport) -> bool {
    let sent = report.highest_seq.wrapping_sub(before.highest_seq);
    let whole = report.frames_complete.wrapping_sub(before.frames_complete);
    sent.wrapping_sub(whole) > u32::from(report.assembler_depth)
        || report.frames_dropped != before.frames_dropped
}

fn pixels((width, height): (u32, u32)) -> u32 {
    width.saturating_mul(height)
}

/// Whether frame `seq` comes after frame `than`.
fn is_after(seq: u32, than: u32) -> bool {
    let ahead = seq.wrapping_sub(than);
    ahead != 0 && ahead <= u32::MAX / 2
}

/// Where the refusals are kept, beside the app's other files.
pub const RECORD: &str = "large-hevc-refused.json";

const DAY_S: u64 = 24 * 60 * 60;
/// Then the iPad is tried again: it may have been updated, or replaced by
/// another with the same id.
const KEPT_S: u64 = 30 * DAY_S;

/// An iPad didn't show such a picture of `pixels`.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Refusal {
    pixels: u32,
    /// In seconds since 1970.
    at: u64,
    /// Counts after a restart of the app too. One mistake shouldn't, so it
    /// takes a second refusal, in another run of the app or on another day,
    /// or the user, who turned HEVC off.
    lasting: bool,
    /// Since the app started. Every refusal counts until it closes.
    #[serde(skip)]
    this_run: bool,
}

impl Refusal {
    /// A clock set back must not keep one for longer.
    fn expired(&self, now: u64) -> bool {
        self.at.abs_diff(now) >= KEPT_S
    }
}

type Devices = BTreeMap<u64, Vec<Refusal>>;

/// The iPads that didn't show such a picture, by the id they send when they
/// connect. One that sent no id is not remembered. The first refusal is only
/// noted on disk, to know a second one.
#[derive(Default)]
pub(super) struct Refusals {
    devices: Arc<Mutex<Devices>>,
    /// The pixels of a picture each showed and then stopped showing.
    stopped: BTreeMap<u64, u32>,
    path: Option<PathBuf>,
}

impl Refusals {
    /// None when the file is missing or unreadable.
    pub fn open(path: PathBuf) -> Self {
        let devices = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self {
            devices: Arc::new(Mutex::new(devices)),
            stopped: BTreeMap::new(),
            path: Some(path),
        }
    }

    /// From how many pixels on `device` gets no such picture.
    pub fn limit(&self, device: u64, now: u64) -> Option<u32> {
        let devices = self.devices.lock();
        let refusals = devices.get(&device)?.iter();
        refusals
            .filter(|refusal| (refusal.lasting || refusal.this_run) && !refusal.expired(now))
            .map(|refusal| refusal.pixels)
            .min()
    }

    pub fn add(&self, device: u64, pixels: u32, by_user: bool, now: u64) {
        if device == 0 {
            return;
        }
        let mut devices = self.devices.lock();
        devices.retain(|_, refusals| {
            refusals.retain(|refusal| !refusal.expired(now));
            !refusals.is_empty()
        });
        let refusals = devices.entry(device).or_default();
        let earlier = refusals
            .iter()
            .filter(|refusal| !refusal.this_run || refusal.at.abs_diff(now) >= DAY_S)
            .map(|refusal| refusal.pixels)
            .min();
        let mut refuse = |pixels, lasting| {
            refusals.push(Refusal {
                pixels,
                at: now,
                lasting,
                this_run: true,
            });
        };
        // Twice is from the larger of both sizes on.
        if let Some(larger) = earlier.filter(|&earlier| earlier > pixels) {
            refuse(larger, true);
        }
        let again = earlier.is_some_and(|earlier| earlier <= pixels);
        refuse(pixels, again || by_user);
        drop(devices);
        self.save();
    }

    /// `device` showed such a picture and then stopped. The second time, the
    /// pixels from which on it is refused.
    pub fn stopped_again(&mut self, device: u64, pixels: u32) -> Option<u32> {
        if device == 0 {
            return None;
        }
        self.stopped
            .insert(device, pixels)
            .map(|earlier| earlier.max(pixels))
    }

    pub fn clear(&mut self) {
        self.stopped.clear();
        if !std::mem::take(&mut *self.devices.lock()).is_empty() {
            self.save();
        }
    }

    /// On a thread of its own: the session's lock is held here. Each write
    /// takes the newest content, so their order doesn't matter.
    fn save(&self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let devices = Arc::clone(&self.devices);
        let write = move || {
            static WRITING: Mutex<()> = Mutex::new(());
            let _writing = WRITING.lock();
            let text = serde_json::to_string(&*devices.lock()).expect("numbers are valid JSON");
            crate::vdd_settings::write_record(&path, &text)
        };
        let spawned = std::thread::Builder::new()
            .name("hevc-save".into())
            .spawn(move || {
                if let Err(error) = write() {
                    warn!(%error, "Could not save which iPads show no HEVC of a large screen");
                }
            });
        if let Err(error) = spawned {
            warn!(%error, "Could not save which iPads show no HEVC of a large screen");
        }
    }
}

/// Seconds since 1970.
pub(super) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use eternal_wire::v2::control::{
        ByeReason, ControlMessage, Hello2, KeyframeRequest, StreamConfig, CAP_DECODE_H264,
        CAP_DECODE_HEVC,
    };

    use super::super::link::PeerId;
    use super::super::session::{ConfigSource, Session};
    use super::*;

    const WIDE: (u32, u32) = (5120, 1440);
    const WIDER: (u32, u32) = (7680, 2160);
    const IPAD: u64 = 42;
    const EPOCH: u32 = 7;

    struct Pc;

    impl ConfigSource for Pc {
        fn stream_config(&self) -> StreamConfig {
            StreamConfig {
                stream_epoch: EPOCH,
                width: WIDE.0 as u16,
                height: WIDE.1 as u16,
                fps: 60,
                codec: 0,
                flags: 0,
                bitrate_bps: 15_000_000,
            }
        }

        fn host_name(&self) -> String {
            "test".into()
        }
    }

    /// What reaches the iPad and what it does with it, in the half second up
    /// to a report.
    #[derive(Clone, Copy)]
    enum Half {
        /// Frames arrive and none is decoded.
        Undecoded(u32),
        /// Frames arrive and are shown.
        Shown(u32),
        /// Frames arrive in part, and are given up.
        Broken(u32),
        /// One frame, still arriving at the report.
        Arriving,
    }

    /// An iPad and the PC it is connected to.
    struct Ipad {
        session: Session,
        now: Instant,
        started: Instant,
        nonce: u32,
        device: u64,
        size: (u32, u32),
        epoch: u32,
        next: u32,
        report: ReceiverReport,
    }

    impl Ipad {
        fn new(session: Session) -> Self {
            let now = Instant::now();
            Self {
                session,
                now,
                started: now,
                nonce: 0,
                device: IPAD,
                size: WIDE,
                epoch: EPOCH,
                next: 0,
                report: ReceiverReport::default(),
            }
        }

        fn send(&mut self, message: ControlMessage) {
            let peer = PeerId::udp(([10, 0, 0, 5], 50_000).into());
            let id = self.session.session_id().unwrap_or(0);
            self.session
                .handle_control(peer, id, message, &Pc, self.now);
        }

        fn refused(&self) -> bool {
            self.session.large_hevc_refused(self.size)
        }

        /// A new session, whose first frame is a keyframe of the large
        /// screen. True if it goes out as HEVC.
        fn connect(&mut self) -> bool {
            self.nonce += 1;
            let hello = ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: self.nonce,
                listen_port: 50_000,
                decoder_caps: CAP_DECODE_H264 | CAP_DECODE_HEVC,
                feature_caps: 0,
                screen_px_w: 2388,
                screen_px_h: 1668,
                screen_pt_w: 1194,
                screen_pt_h: 834,
                refresh_hz: 60,
                device_name: "Test iPad".into(),
                device_id: self.device,
                preferred_fps: 0,
                auth_token: [0; 16],
                pairing_code: 0,
            });
            self.send(hello);
            self.started = self.now;
            self.count_from_here();
            let hevc = !self.refused();
            self.keyframe(hevc.then_some(self.size));
            hevc
        }

        fn count_from_here(&mut self) {
            self.report = ReceiverReport {
                stream_epoch: self.epoch,
                highest_seq: self.next.wrapping_sub(1),
                ..ReceiverReport::default()
            };
        }

        /// The stream restarts: the same session, counted anew.
        fn restart(&mut self) {
            self.epoch += 1;
            self.count_from_here();
            self.keyframe(Some(self.size));
        }

        fn leave(&mut self) {
            self.send(ControlMessage::Bye(ByeReason::UserDisconnect));
        }

        fn keyframe(&mut self, large_hevc: Option<(u32, u32)>) {
            let id = self.session.session_id().unwrap();
            self.session
                .note_keyframe_sent(id, (self.epoch, self.next), large_hevc, self.now);
        }

        fn asks(&mut self, reason: KeyframeReason) {
            self.send(ControlMessage::KeyframeRequest(KeyframeRequest {
                stream_epoch: self.epoch,
                last_complete_seq: 0,
                reason,
                max_media_dgram: 0,
            }));
        }

        /// Half a second passes, and the iPad reports. True once the PC took
        /// HEVC from it.
        fn half(&mut self, half: Half) -> bool {
            self.now += Duration::from_millis(500);
            let report = &mut self.report;
            report.decode_fps_x10 = 0;
            report.assembler_depth = 0;
            let frames = match half {
                Half::Undecoded(frames) => {
                    report.frames_complete += frames;
                    frames
                }
                Half::Shown(frames) => {
                    report.frames_complete += frames;
                    report.decode_fps_x10 = (frames * 20) as _;
                    report.e2e_latency_ms_x10 = 300;
                    frames
                }
                Half::Broken(frames) => {
                    report.frames_dropped += frames;
                    frames
                }
                Half::Arriving => {
                    report.assembler_depth = 1;
                    1
                }
            };
            self.next = self.next.wrapping_add(frames);
            report.highest_seq = self.next.wrapping_sub(1);
            let report = ControlMessage::ReceiverReport(*report);
            self.send(report);
            self.refused()
        }

        /// How long after connecting the PC took HEVC from it, within the
        /// 10 s it waits for a picture.
        fn refused_after(&mut self, mut each: impl FnMut(&mut Self) -> Half) -> Option<Duration> {
            while self.now < self.started + Duration::from_secs(10) {
                let half = each(self);
                if self.half(half) {
                    return Some(self.now - self.started);
                }
            }
            None
        }
    }

    fn new_ipad() -> Ipad {
        let mut ipad = Ipad::new(Session::new(1));
        assert!(ipad.connect());
        ipad
    }

    /// Its decoder never opens, so it asks for nothing (iPads up to 0.3.2).
    #[test]
    fn an_ipad_whose_frames_arrive_undecoded_gets_h264_in_its_first_try() {
        for frames in [30, 1] {
            let after = new_ipad().refused_after(|_| Half::Undecoded(frames));
            let after = after.expect("no picture");
            assert!(after <= Duration::from_millis(3_500), "{after:?}");
        }
    }

    /// The keyframe is large: the first report comes while it arrives.
    #[test]
    fn a_keyframe_that_takes_a_while_to_arrive_counts_too() {
        let mut ipad = new_ipad();
        ipad.next = 1;
        ipad.report.assembler_depth = 1;
        ipad.now += Duration::from_millis(500);
        ipad.report.highest_seq = 0;
        let report = ControlMessage::ReceiverReport(ipad.report);
        ipad.send(report);
        // It is whole now, and nine more.
        ipad.report.frames_complete = 1;
        let after = ipad.refused_after(|_| Half::Undecoded(9));
        assert!(after.expect("no picture") <= Duration::from_secs(4));
    }

    /// iPads from 0.3.4 on ask every 600 ms.
    #[test]
    fn an_ipad_that_keeps_asking_for_a_keyframe_gets_h264_sooner() {
        let after = new_ipad().refused_after(|ipad| {
            ipad.asks(KeyframeReason::DecodeError);
            ipad.keyframe(Some(WIDE));
            Half::Undecoded(30)
        });
        let after = after.expect("no picture");
        assert!(after <= Duration::from_secs(2), "{after:?}");
    }

    #[test]
    fn an_ipad_that_left_without_a_picture_gets_h264_when_it_is_back() {
        for leaves in [false, true] {
            let mut ipad = new_ipad();
            for _ in 0..5 {
                assert!(!ipad.half(Half::Undecoded(30)));
            }
            if leaves {
                ipad.leave();
            }
            assert!(!ipad.connect(), "HEVC again, left: {leaves}");
        }
    }

    /// It had no time to show a picture.
    #[test]
    fn an_ipad_that_leaves_at_once_is_no_refusal() {
        for halves in [1, 2, 4] {
            let mut ipad = new_ipad();
            for _ in 0..halves {
                assert!(!ipad.half(Half::Undecoded(30)));
            }
            ipad.leave();
            assert!(ipad.connect(), "{halves}");
        }
    }

    /// The picture is there, its frames don't stop, and the decoder does. The
    /// iPad asks for keyframes and reconnects after 5 s.
    #[test]
    fn an_ipad_that_stops_showing_the_picture_twice_gets_h264() {
        // With a second of pictures, and with only the first.
        for first in [Half::Shown(30), Half::Undecoded(30)] {
            let mut ipad = new_ipad();
            let stops = |ipad: &mut Ipad| {
                ipad.half(first);
                ipad.report.e2e_latency_ms_x10 = 300;
                for _ in 0..8 {
                    ipad.asks(KeyframeReason::DecodeError);
                    ipad.asks(KeyframeReason::Resume);
                    ipad.keyframe(Some(WIDE));
                    assert!(!ipad.half(Half::Undecoded(30)), "taken as it streams");
                }
            };
            stops(&mut ipad);
            assert!(ipad.connect(), "after the first time");
            stops(&mut ipad);
            assert!(!ipad.connect(), "after the second time");
        }
    }

    /// The same for one that asks for nothing.
    #[test]
    fn a_picture_that_stops_in_a_restarted_stream_counts_too() {
        let mut ipad = new_ipad();
        for again in [true, false] {
            ipad.half(Half::Shown(30));
            ipad.restart();
            for _ in 0..9 {
                assert!(!ipad.half(Half::Undecoded(30)), "it was shown before");
            }
            assert_eq!(ipad.connect(), again);
        }
    }

    /// Nothing arrives any more after the restart. The counts from before it
    /// must not look like frames.
    #[test]
    fn a_restarted_stream_that_sends_nothing_did_not_stop() {
        let mut ipad = new_ipad();
        for _ in 0..3 {
            ipad.half(Half::Shown(30));
            ipad.restart();
            for _ in 0..9 {
                ipad.half(Half::Undecoded(0));
            }
            assert!(ipad.connect());
        }
    }

    #[test]
    fn a_picture_that_goes_on_or_pauses_or_loses_frames_did_not_stop() {
        type Each = fn(usize) -> Half;
        let cases: [(&str, Each); 5] = [
            ("shown", |_| Half::Shown(30)),
            // Two pictures within a second only now and then.
            ("still desktop", |n| match n % 3 {
                0 => Half::Shown(1),
                1 => Half::Undecoded(1),
                _ => Half::Undecoded(0),
            }),
            ("paused", |_| Half::Undecoded(0)),
            ("held shortly", |n| {
                if n < 4 {
                    Half::Shown(30)
                } else {
                    Half::Undecoded(30)
                }
            }),
            // No keyframe gets through after the loss.
            ("lost", |n| {
                if n == 0 {
                    Half::Broken(3)
                } else {
                    Half::Undecoded(30)
                }
            }),
        ];
        for (name, each) in cases {
            let mut ipad = new_ipad();
            for _ in 0..3 {
                ipad.half(Half::Shown(30));
                for n in 0..9 {
                    ipad.half(each(n));
                }
                assert!(ipad.connect(), "{name}");
            }
        }
    }

    #[test]
    fn an_ipad_that_showed_the_picture_keeps_hevc() {
        let mut ipad = new_ipad();
        assert!(!ipad.half(Half::Undecoded(5)));
        assert!(!ipad.half(Half::Shown(30)));
        // A stalled decoder and a loss later on are no refusal.
        let after = ipad.refused_after(|ipad| {
            ipad.asks(KeyframeReason::DecodeError);
            Half::Undecoded(30)
        });
        assert_eq!(after, None);
        assert!(ipad.connect());
    }

    /// No keyframe gets through whole, whatever the iPad asks for: the
    /// frames after it can't be decoded either.
    #[test]
    fn a_slow_network_is_no_refusal() {
        for reason in [
            KeyframeReason::DecodeError,
            KeyframeReason::GapLoss,
            KeyframeReason::Startup,
        ] {
            let mut turn = 0;
            let mut ipad = new_ipad();
            let after = ipad.refused_after(|ipad| {
                ipad.asks(reason);
                turn += 1;
                match turn % 3 {
                    0 => Half::Undecoded(20),
                    1 => {
                        ipad.keyframe(Some(WIDE));
                        Half::Arriving
                    }
                    _ => Half::Broken(3),
                }
            });
            assert_eq!(after, None, "{reason:?}");
            assert!(ipad.connect(), "{reason:?}");
        }
    }

    /// Frames are lost after the picture was shown, and at every report the
    /// next one is on its way.
    #[test]
    fn a_loss_shows_while_frames_arrive() {
        for dropped in [0, 1] {
            let mut ipad = new_ipad();
            for _ in 0..3 {
                ipad.half(Half::Shown(30));
                ipad.report.frames_dropped += dropped;
                ipad.next += 1;
                for _ in 0..9 {
                    ipad.now += Duration::from_millis(500);
                    ipad.next += 29;
                    ipad.report.decode_fps_x10 = 0;
                    ipad.report.frames_complete += 29;
                    ipad.report.highest_seq = ipad.next;
                    ipad.report.assembler_depth = 1;
                    let report = ControlMessage::ReceiverReport(ipad.report);
                    ipad.send(report);
                }
                assert!(ipad.connect(), "dropped: {dropped}");
            }
        }
    }

    /// The keyframe arrived, and the iPad asks for others because it lost
    /// frames. It shows the picture before its time is up.
    #[test]
    fn asking_because_of_lost_frames_is_no_refusal() {
        for reason in [KeyframeReason::GapLoss, KeyframeReason::Startup] {
            let mut ipad = new_ipad();
            for _ in 0..6 {
                ipad.asks(reason);
                ipad.keyframe(Some(WIDE));
                assert!(!ipad.half(Half::Undecoded(5)), "{reason:?}");
            }
            assert!(!ipad.half(Half::Shown(30)), "{reason:?}");
            assert!(ipad.connect(), "{reason:?}");
        }
    }

    /// Before a picture, a restarted stream gives the iPad its time again.
    #[test]
    fn a_restarted_stream_starts_the_count_again() {
        let mut ipad = new_ipad();
        for _ in 0..3 {
            for _ in 0..5 {
                assert!(!ipad.half(Half::Undecoded(30)));
            }
            ipad.restart();
        }
        ipad.started = ipad.now;
        assert!(ipad.refused_after(|_| Half::Undecoded(30)).is_some());
    }

    /// Nothing arrives after the first frames, and a report from before
    /// them comes late. Its counts must not look like new frames.
    #[test]
    fn an_overtaken_report_is_ignored() {
        let mut ipad = new_ipad();
        ipad.half(Half::Undecoded(3));
        for _ in 0..8 {
            assert!(!ipad.half(Half::Undecoded(0)));
        }
        let mut overtaken = ipad.report;
        overtaken.highest_seq -= 2;
        overtaken.frames_complete -= 2;
        ipad.send(ControlMessage::ReceiverReport(overtaken));
        assert!(!ipad.refused());
    }

    /// Nothing arrives after the keyframe: the network, not the decoder.
    #[test]
    fn a_stream_that_stops_arriving_is_no_refusal() {
        let mut first = true;
        let after =
            new_ipad().refused_after(|_| Half::Undecoded(u32::from(std::mem::take(&mut first))));
        assert_eq!(after, None);
    }

    /// A still desktop sends a frame every 750 ms, too few for a rate. The
    /// iPad's clock is set after a second, and then it says how late the
    /// last frame was.
    #[test]
    fn a_still_desktop_is_no_refusal() {
        let mut ipad = new_ipad();
        let mut turn = 0;
        let after = ipad.refused_after(|ipad| {
            turn += 1;
            if turn == 4 {
                ipad.report.e2e_latency_ms_x10 = 300;
            }
            Half::Undecoded(u32::from(turn % 3 != 2))
        });
        assert_eq!(after, None);
        assert!(ipad.connect());
    }

    /// The screen grows while the iPad shows it as H.264. The latency it
    /// reports stays from that picture, and so does the rate for a second.
    #[test]
    fn a_screen_that_grows_while_it_streams_is_followed_too() {
        for shows in [false, true] {
            let mut ipad = Ipad::new(Session::new(1));
            ipad.connect();
            ipad.keyframe(None);
            for _ in 0..6 {
                assert!(!ipad.half(Half::Shown(30)));
            }
            ipad.keyframe(Some(WIDE));
            ipad.started = ipad.now;
            assert!(!ipad.half(Half::Shown(30)));
            let after = ipad.refused_after(|_| {
                if shows {
                    Half::Shown(30)
                } else {
                    Half::Undecoded(30)
                }
            });
            assert_eq!(after.is_none(), shows, "{after:?}");
            assert!(after.unwrap_or_default() <= Duration::from_secs(6));
        }
    }

    /// It shows one large size and not a larger one. Each counts for itself
    /// and for what is larger, whichever way the screen is turned.
    #[test]
    fn a_refusal_counts_for_that_size_and_larger_ones() {
        let mut ipad = new_ipad();
        for _ in 0..4 {
            assert!(!ipad.half(Half::Shown(30)));
        }
        ipad.size = WIDER;
        ipad.keyframe(Some(WIDER));
        ipad.started = ipad.now;
        assert!(!ipad.half(Half::Shown(30)));
        let after = ipad.refused_after(|_| Half::Undecoded(30));
        assert!(after.expect("no picture") <= Duration::from_secs(6));
        for (size, hevc) in [
            (WIDER, false),
            ((2160, 7680), false),
            ((7680, 4320), false),
            (WIDE, true),
        ] {
            ipad.size = size;
            assert_eq!(ipad.connect(), hevc, "{size:?}");
        }
        ipad.refused_after(|_| Half::Undecoded(30)).unwrap();
        for size in [WIDE, WIDER] {
            ipad.size = size;
            assert!(!ipad.connect(), "{size:?}");
        }
        ipad.size = (5120, 1080);
        assert!(ipad.connect());
    }

    /// The app, started again and again with one file.
    struct App(PathBuf);

    impl App {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("large-hevc-refused-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(RECORD);
            let _ = std::fs::remove_file(&path);
            Self(path)
        }

        fn start(&self) -> Ipad {
            let mut session = Session::new(1);
            session.keep_large_hevc_refusals(self.0.clone());
            Ipad::new(session)
        }

        fn saved(&self) -> Devices {
            std::fs::read_to_string(&self.0)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default()
        }

        /// Waits for the file, which a thread writes.
        fn saves(&self, what: impl Fn(&Devices) -> bool) {
            let until = Instant::now() + Duration::from_secs(10);
            while !what(&self.saved()) {
                assert!(Instant::now() < until, "not saved");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn days_pass(&self, days: u64) {
            let mut devices = self.saved();
            for refusal in devices.values_mut().flatten() {
                refusal.at -= days * DAY_S;
            }
            std::fs::write(&self.0, serde_json::to_string(&devices).unwrap()).unwrap();
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
        }
    }

    fn lasting(devices: &Devices) -> bool {
        devices.values().flatten().any(|refusal| refusal.lasting)
    }

    /// The first refusal counts until the app closes. A second one, after a
    /// restart, counts for 30 days, and then the iPad is tried again.
    #[test]
    fn a_refusal_lasts_only_when_it_happens_again() {
        let app = App::new("again");
        let mut ipad = app.start();
        assert!(ipad.connect());
        ipad.refused_after(|_| Half::Undecoded(30)).unwrap();
        assert!(!ipad.connect());
        app.saves(|devices| !devices.is_empty());
        assert!(!lasting(&app.saved()));

        let mut ipad = app.start();
        assert!(ipad.connect(), "one refusal outlived the app");
        ipad.refused_after(|_| Half::Undecoded(30)).unwrap();
        assert!(!ipad.connect());
        app.saves(lasting);

        app.days_pass(29);
        let mut ipad = app.start();
        assert!(!ipad.connect(), "forgotten");
        // Another iPad isn't affected.
        ipad.leave();
        ipad.device = 43;
        assert!(ipad.connect());

        app.days_pass(1);
        let mut ipad = app.start();
        assert!(ipad.connect(), "kept for more than 30 days");
        // The old ones don't count for this one.
        ipad.refused_after(|_| Half::Undecoded(30)).unwrap();
        app.saves(|devices| !lasting(devices));
        assert!(app.start().connect());
    }

    /// On another day too, without a restart. At two sizes it is the larger
    /// one that was refused twice.
    #[test]
    fn a_refusal_on_another_day_lasts_from_the_larger_size_on() {
        let (wide, wider) = (pixels(WIDE), pixels(WIDER));
        for (later, limit) in [(60, None), (DAY_S, Some(wider))] {
            let app = App::new(&format!("day-{later}"));
            let refusals = Refusals::open(app.0.clone());
            let now = 1_000 * DAY_S;
            refusals.add(IPAD, wider, false, now);
            assert_eq!(refusals.limit(IPAD, now), Some(wider));
            refusals.add(IPAD, wide, false, now + later);
            assert_eq!(refusals.limit(IPAD, now + later), Some(wide));
            app.saves(|devices| devices.values().flatten().any(|r| r.pixels == wide));
            let refusals = Refusals::open(app.0.clone());
            assert_eq!(refusals.limit(IPAD, now + later), limit);
        }
    }

    /// One that sends no id is known only while it is connected.
    #[test]
    fn an_ipad_without_an_id_is_not_remembered() {
        let mut ipad = Ipad::new(Session::new(1));
        ipad.device = 0;
        for _ in 0..2 {
            assert!(ipad.connect());
            ipad.refused_after(|_| Half::Undecoded(30)).unwrap();
        }
        assert!(ipad.connect());
    }

    /// Turning HEVC off in Settings takes it from a large screen too, also
    /// after a restart: the user chose it. Turning it on lets every iPad try
    /// one again.
    #[test]
    fn the_hevc_setting_counts_for_a_large_screen() {
        let app = App::new("setting");
        let mut ipad = app.start();
        ipad.connect();
        ipad.half(Half::Shown(30));
        ipad.session.hevc_chosen(false);
        assert!(ipad.refused());
        assert!(!ipad.connect());
        app.saves(lasting);
        let mut ipad = app.start();
        assert!(!ipad.connect());
        ipad.session.hevc_chosen(true);
        assert!(!ipad.refused());
        assert!(ipad.connect());
        app.saves(Devices::is_empty);
        // Off while a smaller screen streams says nothing about a large one.
        ipad.keyframe(None);
        ipad.session.hevc_chosen(false);
        assert!(!ipad.refused());
    }

    /// It forgets a picture that stopped once as well.
    #[test]
    fn turning_hevc_on_forgets_a_picture_that_stopped() {
        let mut ipad = new_ipad();
        for _ in 0..3 {
            ipad.half(Half::Shown(30));
            for _ in 0..8 {
                ipad.half(Half::Undecoded(30));
            }
            assert!(ipad.connect());
            ipad.session.hevc_chosen(true);
        }
    }
}
