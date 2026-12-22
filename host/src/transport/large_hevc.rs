//! Whether an iPad shows the HEVC picture of a screen too large for H.264 on
//! the graphics card (see `encoder::too_large_for_h264`).
//!
//! Every iPad says it decodes HEVC, not up to which size, so the PC reads it
//! from what each iPad since 0.3.0 sends anyway. Its reports count the frames
//! that arrived whole, decoded or not, and say how fast and how late it
//! decoded, which stays 0 until it has decoded one. One that doesn't show the
//! picture gets H.264 from the processor instead, in time for its first try:
//! it gives up after 10 s without a picture.
//!
//! Only a keyframe known to have arrived whole counts against an iPad. On a
//! slow network the picture is missing for another reason.

use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eternal_wire::v2::control::{KeyframeReason, ReceiverReport};
use parking_lot::Mutex;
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
/// After another picture, its decoding still shows in reports for a second.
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
    /// The client doesn't show such a picture.
    pub refused: bool,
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
}

/// Since a report showed that a keyframe arrived whole.
struct Arrived {
    /// From when a picture is missed.
    from: Instant,
    frames_complete: u32,
    last_report: Instant,
    reports: u32,
    asks: u32,
}

impl Watch {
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
            self.run.take_if(|run| !run.shown);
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
        });
        if !run.shown && run.arrived.is_none() {
            if run.keyframes.len() == KEYFRAMES_KEPT {
                run.keyframes.pop_front();
            }
            run.keyframes.push_back(seq);
        }
    }

    /// The client reported. True once it is clear that it shows no picture.
    pub fn reported(&mut self, report: &ReceiverReport, now: Instant) -> bool {
        // One of another stream, or overtaken by the last.
        if self.epoch != Some(report.stream_epoch)
            || is_after(self.last.highest_seq, report.highest_seq)
        {
            return false;
        }
        self.last = *report;
        // A keyframe takes a while to arrive: a report can fall in between.
        let before = self.settled;
        if report.assembler_depth == 0 {
            self.settled = *report;
        }
        let Some(run) = self.run.as_mut().filter(|run| !run.shown) else {
            return false;
        };
        // The latency stays from the last frame decoded, so after another
        // picture only the rate counts.
        run.shown = if run.after_another {
            report.decode_fps_x10 > 0 && now >= run.started + SETTLE
        } else {
            report.decode_fps_x10 > 0 || report.e2e_latency_ms_x10 > 0
        };
        if run.shown {
            return false;
        }
        if let Some(arrived) = run.arrived.as_mut() {
            arrived.last_report = now;
            arrived.reports += u32::from(now >= arrived.from);
        } else if run.keyframe_arrived(&before, report) {
            run.arrived = Some(Arrived {
                from: if run.after_another {
                    now.max(run.started + SETTLE)
                } else {
                    now
                },
                frames_complete: report.frames_complete,
                last_report: now,
                reports: 0,
                asks: 0,
            });
        }
        self.shows_nothing(now)
    }

    /// The client asked for a keyframe. True once it is clear that it shows
    /// no picture.
    pub fn asked(&mut self, reason: KeyframeReason, now: Instant) -> bool {
        // The other reasons are frames that didn't arrive.
        if !matches!(reason, KeyframeReason::DecodeError | KeyframeReason::Resume) {
            return false;
        }
        if let Some(arrived) = self.run.as_mut().and_then(|run| run.arrived.as_mut()) {
            arrived.asks += 1;
        }
        self.shows_nothing(now)
    }

    /// Whether the client was there long enough to show a picture that
    /// arrived, and didn't, as its session ends.
    pub fn left_without_a_picture(&self) -> bool {
        self.missing()
            .is_some_and(|arrived| arrived.last_report >= arrived.from + LEFT_AFTER)
    }

    /// Such a picture streams now.
    pub fn streaming(&self) -> bool {
        self.run.is_some()
    }

    fn missing(&self) -> Option<&Arrived> {
        self.run
            .as_ref()
            .filter(|run| !run.shown)
            .and_then(|run| run.arrived.as_ref())
    }

    fn shows_nothing(&self, now: Instant) -> bool {
        let Some(arrived) = self.missing() else {
            return false;
        };
        let since = self
            .last
            .frames_complete
            .wrapping_sub(arrived.frames_complete);
        let undecoded = now >= arrived.from + DECODE_WITHIN
            && arrived.reports >= SILENT_REPORTS
            && since >= FRAMES_AFTER;
        let asks = now >= arrived.from + ASKS_AFTER && arrived.reports > 0 && arrived.asks >= ASKS;
        undecoded || asks
    }
}

impl Run {
    /// Whether a keyframe is among the frames after `before` and up to
    /// `report`, and every one of those arrived whole. `highest_seq` counts
    /// a frame from its first packet, so one lost shows as a difference.
    fn keyframe_arrived(&mut self, before: &ReceiverReport, report: &ReceiverReport) -> bool {
        if report.assembler_depth > 0 {
            return false;
        }
        let whole = report.highest_seq.wrapping_sub(before.highest_seq)
            == report.frames_complete.wrapping_sub(before.frames_complete)
            && report.frames_dropped == before.frames_dropped;
        let among = self
            .keyframes
            .iter()
            .any(|&seq| is_after(seq, before.highest_seq) && !is_after(seq, report.highest_seq));
        self.keyframes
            .retain(|&seq| is_after(seq, report.highest_seq));
        whole && among
    }
}

/// Whether frame `seq` comes after frame `than`.
fn is_after(seq: u32, than: u32) -> bool {
    let ahead = seq.wrapping_sub(than);
    ahead != 0 && ahead <= u32::MAX / 2
}

/// Where the iPads are kept, beside the app's other files.
pub const RECORD: &str = "large-hevc-refused.json";

/// The iPads that didn't show such a picture, by the id they send when they
/// connect. Kept on disk, so each is tried only once.
#[derive(Default)]
pub(super) struct Refusals {
    devices: Arc<Mutex<BTreeSet<u64>>>,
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
            path: Some(path),
        }
    }

    pub fn contains(&self, device: u64) -> bool {
        self.devices.lock().contains(&device)
    }

    /// An iPad that sent no id is not remembered.
    pub fn add(&self, device: u64) {
        if device != 0 && self.devices.lock().insert(device) {
            self.save();
        }
    }

    pub fn clear(&self) {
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

        /// A new session, whose first frame is a keyframe of the wide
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
            self.report = ReceiverReport {
                stream_epoch: EPOCH,
                highest_seq: self.next.wrapping_sub(1),
                ..ReceiverReport::default()
            };
            let hevc = !self.session.large_hevc_refused();
            self.keyframe(hevc.then_some(WIDE));
            hevc
        }

        fn keyframe(&mut self, large_hevc: Option<(u32, u32)>) {
            let id = self.session.session_id().unwrap();
            self.session
                .note_keyframe_sent(id, (EPOCH, self.next), large_hevc, self.now);
        }

        fn asks(&mut self, reason: KeyframeReason) {
            self.send(ControlMessage::KeyframeRequest(KeyframeRequest {
                stream_epoch: EPOCH,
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
            self.session.large_hevc_refused()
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
                ipad.send(ControlMessage::Bye(ByeReason::UserDisconnect));
            }
            assert!(!ipad.connect(), "HEVC again, left: {leaves}");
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

    #[test]
    fn an_ipad_is_remembered_and_only_that_one() {
        let dir =
            std::env::temp_dir().join(format!("large-hevc-refused-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(RECORD);
        let _ = std::fs::remove_file(&path);
        let mut pc = Session::new(1);
        pc.keep_large_hevc_refusals(path.clone());
        let mut ipad = Ipad::new(pc);
        ipad.connect();
        ipad.refused_after(|_| Half::Undecoded(30)).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while !Refusals::open(path.clone()).contains(IPAD) {
            assert!(Instant::now() < until, "not saved");
            std::thread::sleep(Duration::from_millis(5));
        }
        // The app starts again.
        let mut pc = Session::new(2);
        pc.keep_large_hevc_refusals(path);
        let mut ipad = Ipad::new(pc);
        assert!(!ipad.connect());
        ipad.send(ControlMessage::Bye(ByeReason::UserDisconnect));
        ipad.device = 43;
        assert!(ipad.connect());
        // One that sends no id is known only while it is connected.
        ipad.send(ControlMessage::Bye(ByeReason::UserDisconnect));
        ipad.device = 0;
        assert!(ipad.connect());
        ipad.refused_after(|_| Half::Undecoded(30)).unwrap();
        assert!(ipad.connect());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Turning HEVC off in Settings takes it from a large screen too, and
    /// turning it on lets the iPad try one again.
    #[test]
    fn the_hevc_setting_counts_for_a_large_screen() {
        let mut ipad = new_ipad();
        ipad.half(Half::Shown(30));
        ipad.session.hevc_chosen(false);
        assert!(ipad.session.large_hevc_refused());
        assert!(!ipad.connect());
        ipad.session.hevc_chosen(true);
        assert!(ipad.connect());
        // Off while a smaller screen streams says nothing about a large one.
        ipad.keyframe(None);
        ipad.session.hevc_chosen(false);
        assert!(!ipad.session.large_hevc_refused());
    }
}
