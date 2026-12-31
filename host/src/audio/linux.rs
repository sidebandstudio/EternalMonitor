//! Capture a sink's monitor through PulseAudio or PipeWire-Pulse. Never
//! open a generic source, which may silently select a microphone.
use super::{
    resample::{PcmBlock, PcmFormat},
    AudioResult,
};
use gstreamer_app::{gst, prelude::*, AppSink};
mod pulse;
mod restore;
mod route;
pub use restore::give_back_outputs;
pub use route::run_router_if_requested;

use crate::control::SharedControl;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

fn monitor(sink: &str) -> AudioResult<String> {
    let list = route::pactl(&["-f", "json", "list", "sinks"])?;
    let sinks: Vec<serde_json::Value> = serde_json::from_str(&list)?;
    sinks
        .iter()
        .find(|s| s["name"] == sink)
        .and_then(|s| s["monitor_source"].as_str())
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "The audio output has no monitor source".into())
}

/// How long a route that an ending capture holds may take to be given back:
/// its helper tries for 5 s, then the host once more.
const RELEASE_WITHIN: Duration = Duration::from_secs(10);

/// The default output. While it is a route that an ending capture is giving
/// back, waits a while for the PC's own output to return, doing `meanwhile`
/// and stopping early once `go_on` says so. Never that route: an error if
/// it is still the default by then.
fn own_default(mut meanwhile: impl FnMut(), go_on: impl Fn() -> bool) -> AudioResult<String> {
    let until = Instant::now() + RELEASE_WITHIN;
    loop {
        // A restarting server can answer before it has a default. Keep
        // the same deadline for this gap and for a retiring capture.
        match route::default_sink() {
            Ok(sink) if !restore::is_route_sink(&sink) => return Ok(sink),
            _ if Instant::now() < until && go_on() => {}
            Err(error) => return Err(error),
            Ok(_) => return Err("The PC's audio output is still being given back".into()),
        }
        meanwhile();
        std::thread::sleep(Duration::from_millis(100));
    }
}

// A default device can be advertised before it is enumerated. Only
// accept the requested output's monitor, even during a device change.
fn wait_for_monitor(sink: &str) -> AudioResult<String> {
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        match monitor(sink) {
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(40)),
            result => return result,
        }
    }
}

struct Capture {
    pipeline: gst::Pipeline,
    sink: AppSink,
    pub name: String,
}

impl Capture {
    fn open(sink: &str) -> AudioResult<Self> {
        Self::start(wait_for_monitor(sink)?)
    }

    /// Asks the sound server nothing, so the audio thread can do it.
    fn start(name: String) -> AudioResult<Self> {
        Self::listen(name)
    }

    /// A meter on one specific output. WirePlumber normally moves even a
    /// monitor recording along with a changed default, which would make
    /// both meters read the very same device after the switch.
    #[cfg(test)]
    fn meter(sink: &str) -> AudioResult<Self> {
        Self::listen(wait_for_monitor(sink)?)
    }

    fn listen(name: String) -> AudioResult<Self> {
        gst::init()?;
        let pipeline=gst::parse::launch("pulsesrc name=output buffer-time=40000 latency-time=10000 ! audioconvert ! audioresample ! audio/x-raw,format=F32LE,layout=interleaved,channels=2,rate=48000 ! appsink name=pcm max-buffers=4 drop=true sync=false")?
            .downcast::<gst::Pipeline>().map_err(|_|"Missing loopback pipeline")?;
        let source = pipeline
            .by_name("output")
            .ok_or("Missing PulseAudio source")?;
        source.set_property("device", &name);
        // Follow output changes ourselves. In particular, a vanished
        // monitor must never let the server move this recording to a mic.
        source.set_property(
            "stream-properties",
            gst::Structure::builder("properties")
                .field("node.dont-reconnect", "true")
                .field("node.dont-fallback", "true")
                .build(),
        );
        let sink = pipeline
            .by_name("pcm")
            .and_then(|e| e.downcast::<AppSink>().ok())
            .ok_or("Missing audio sink")?;
        let source = Self {
            pipeline,
            sink,
            name,
        };
        tracing::debug!(monitor = %source.name, "Capturing the Linux output");
        source.pipeline.set_state(gst::State::Playing)?;
        Ok(source)
    }
    pub fn read(&mut self) -> AudioResult<Option<PcmBlock>> {
        self.pull(gst::ClockTime::from_mseconds(40))?
            .map(|sample| block(&sample))
            .transpose()
    }

    /// The next sound, waiting at most `wait` for it.
    fn pull(&mut self, wait: gst::ClockTime) -> AudioResult<Option<gst::Sample>> {
        if let Some(bus) = self.pipeline.bus() {
            while let Some(msg) = bus.pop() {
                match msg.view() {
                    gst::MessageView::Error(e) => return Err(e.error().into()),
                    gst::MessageView::Eos(_) => return Err("Audio output closed".into()),
                    _ => (),
                }
            }
        }
        Ok(self.sink.try_pull_sample(wait))
    }
}

/// A capture's sound as the audio thread passes it on.
fn block(sample: &gst::Sample) -> AudioResult<PcmBlock> {
    let buffer = sample.buffer().ok_or("Missing audio data")?;
    let data = buffer.map_readable()?;
    if data.len() % 8 != 0 {
        return Err("Incomplete stereo frame".into());
    }
    let samples = data
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect();
    let span = data.len() as u64 / 8 * 1_000_000 / 48_000;
    Ok(PcmBlock {
        format: PcmFormat::STEREO_48K,
        samples,
        capture_ts_us: crate::clock::host_now_us().saturating_sub(span),
        discontinuity: buffer.flags().contains(gst::BufferFlags::DISCONT),
    })
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// Programs that play on another output than `sink` and so don't reach the
/// device: picked for that output by hand, or left by a server that doesn't
/// move them. Never moved: that would override the user's choice.
fn playing_elsewhere(sinks: &str, inputs: &str, sink: &str) -> AudioResult<usize> {
    let sinks: Vec<serde_json::Value> = serde_json::from_str(sinks)?;
    let inputs: Vec<serde_json::Value> = serde_json::from_str(inputs)?;
    let ours = sinks
        .iter()
        .find(|s| s["name"] == sink)
        .map(|s| &s["index"]);
    Ok(inputs
        .iter()
        .filter(|input| input["corked"] == false && Some(&input["sink"]) != ours)
        .count())
}

/// The output the audio thread is to capture next, from the thread that
/// follows the default.
struct Change {
    sink: String,
    monitor: String,
    /// By when its capture must deliver sound to be switched to.
    until: Instant,
    done: mpsc::SyncSender<bool>,
}

pub(super) struct Output {
    pub name: String,
    capture: Capture,
    /// Switched to once it delivers sound. Until then `capture` goes on.
    next: Option<(Capture, Change)>,
    changes: Option<mpsc::Receiver<Change>>,
    stop: Arc<AtomicBool>,
    follower: Option<JoinHandle<()>>,
    /// A dying monitor can send EOS before the desktop announces its
    /// replacement. Ask the follower to reopen even a same-name monitor.
    reopen: Arc<AtomicBool>,
    lost: Option<(Instant, String)>,
}

impl Output {
    pub fn open(shared: SharedControl) -> AudioResult<Self> {
        // Never the output of an earlier capture, which goes away as it ends.
        let session = shared.session.lock().audio_session_id();
        let sink = own_default(
            || (),
            || {
                shared.running.load(Ordering::SeqCst)
                    && shared.session.lock().audio_session_id() == session
            },
        )?;
        let capture = Capture::open(&sink)?;
        let (changes, receiver) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let reopen = Arc::new(AtomicBool::new(false));
        let preference = shared.linux_playback.lock().revision;
        let mut follow = Follow {
            session,
            preference,
            reopen: reopen.clone(),
            shared,
            captured: sink.clone(),
            changes,
            route: None,
            stop: stop.clone(),
            elsewhere: 0,
            plays_too: false,
        };
        let follower = std::thread::Builder::new()
            .name("audio-output".into())
            .spawn(move || follow.run())?;
        Ok(Self {
            name: sink,
            capture,
            next: None,
            changes: Some(receiver),
            stop,
            follower: Some(follower),
            reopen,
            lost: None,
        })
    }

    /// Never waits for the sound server: another thread asks it.
    pub fn read(&mut self) -> AudioResult<Option<PcmBlock>> {
        // Only the latest change counts. An older one is told no as it drops.
        if let Some(change) = self.changes.as_ref().and_then(|c| c.try_iter().last()) {
            self.next = None;
            match Capture::start(change.monitor.clone()) {
                Ok(capture) => self.next = Some((capture, change)),
                Err(error) => {
                    tracing::warn!(%error, output = %change.sink, "Could not capture the audio output");
                    let _ = change.done.send(false);
                }
            }
        }
        if let Some(mut block) = self.switch() {
            self.lost = None;
            self.reopen.store(false, Ordering::Release);
            block.discontinuity = true;
            return Ok(Some(block));
        }
        if self.lost.is_none() {
            match self.capture.read() {
                Ok(block) => return Ok(block),
                Err(error) => {
                    tracing::warn!(%error, "Waiting for the replacement audio monitor");
                    self.lost = Some((Instant::now(), error.to_string()));
                    self.reopen.store(true, Ordering::Release);
                }
            }
        }
        if let Some((since, error)) = &self.lost {
            if since.elapsed() >= RELEASE_WITHIN && self.next.is_none() {
                return Err(error.clone().into());
            }
        }
        std::thread::sleep(Duration::from_millis(10));
        Ok(None)
    }

    /// Switches to the next capture once it delivers sound, and gives that
    /// sound. Starting it is asynchronous: until it delivers, and when it
    /// fails or stays silent too long, the current capture goes on.
    fn switch(&mut self) -> Option<PcmBlock> {
        let (capture, change) = self.next.as_mut()?;
        let delivered = match capture.pull(gst::ClockTime::ZERO) {
            Ok(None) if Instant::now() < change.until => return None,
            Ok(None) => Err("No sound came from the audio output".into()),
            Ok(Some(sample)) => block(&sample),
            Err(error) => Err(error),
        };
        let (capture, change) = self.next.take()?;
        match delivered {
            // Only while the thread that asked still waits for the answer.
            Ok(block) if Instant::now() < change.until && change.done.send(true).is_ok() => {
                self.capture = capture;
                self.name = change.sink;
                Some(block)
            }
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(%error, output = %change.sink, "Could not capture the audio output");
                let _ = change.done.send(false);
                None
            }
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // A move waiting for a capture learns at once that none comes.
        self.next.take();
        self.changes.take();
        // The PC plays again before the next capture may begin.
        if let Some(follower) = self.follower.take() {
            let _ = follower.join();
        }
    }
}

/// Moves the sound to the device and back, and follows the default output.
struct Follow {
    shared: SharedControl,
    session: Option<u32>,
    preference: u64,
    reopen: Arc<AtomicBool>,
    /// The output the audio thread captures.
    captured: String,
    changes: mpsc::Sender<Change>,
    route: Option<route::Route>,
    stop: Arc<AtomicBool>,
    /// Programs that kept playing elsewhere at the last look.
    elsewhere: usize,
    /// The PC plays too, though the user wants it silent: the sound could
    /// not move to the device or stay there. Only until the user lets the PC
    /// play or the device goes; the user's saved choice stays as it is.
    plays_too: bool,
}

impl Follow {
    const LOOK_EVERY: Duration = Duration::from_secs(2);

    fn remember_speaker(&self) {
        if let Some(session) = self.session {
            if self.shared.session.lock().audio_session_id() == Some(session)
                && !self.shared.computer_plays_too.load(Ordering::SeqCst)
            {
                let mut playback = self.shared.linux_playback.lock();
                if playback.revision == self.preference {
                    playback.speaker_session = Some(session);
                }
            }
        }
    }

    fn speaker_chosen(&self) -> bool {
        self.session.is_some() && self.shared.linux_playback.lock().speaker_session == self.session
    }

    fn run(&mut self) {
        // What a run that was ended at once left behind.
        if let Ok(notes) = restore::Notes::here() {
            restore::give_back(&notes);
        }
        let mut looked = Instant::now();
        while !self.stop.load(Ordering::SeqCst) {
            let wanted = self.shared.sound_moves();
            // Who lets the PC play and then wants it silent again gets
            // another try.
            let preference = self.shared.linux_playback.lock().revision;
            self.plays_too &= wanted && self.preference == preference;
            self.preference = preference;
            // Never mute the speaker sink. Some Linux audio servers apply
            // that mute to its monitor as well. Only move sound after this
            // specific device has acknowledged it is playing audio.
            if (wanted && !self.plays_too && !self.speaker_chosen()) != self.route.is_some() {
                if self.route.is_some() {
                    self.leave();
                } else {
                    self.move_sound();
                }
                looked = Instant::now();
            } else if self.route.as_mut().is_some_and(|route| route.exited()) {
                tracing::warn!("The audio helper ended early; the PC plays too");
                self.plays_too = true;
                self.leave();
            } else if self.reopen.load(Ordering::Acquire) {
                // A new server may publish the same sink name. Always
                // create a fresh pipeline after EOS, even for that name.
                if let Ok(sink) = route::default_sink() {
                    if sink == self.captured {
                        if let Ok(monitor) = wait_for_monitor(&sink) {
                            self.capture(&sink, monitor);
                        }
                    } else {
                        self.look();
                    }
                }
                looked = Instant::now();
            } else if looked.elapsed() >= Self::LOOK_EVERY {
                looked = Instant::now();
                self.look();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        // The user can choose another speaker between the last periodic
        // check and a restart. A fresh capture of this session honors it.
        if let Some(route) = &self.route {
            if route::default_sink()
                .is_ok_and(|sink| sink != route.sink && !restore::is_route_sink(&sink))
            {
                self.remember_speaker();
            }
        }
        self.route = None;
    }

    fn move_sound(&mut self) {
        // An earlier capture may still be giving back its route. The sound
        // moves from the output that comes back, never from that route.
        let notes = restore::Notes::here();
        let own = own_default(
            || {
                // Also a route whose helper ended with no one to give it back.
                if let Ok(notes) = &notes {
                    restore::give_back(notes);
                }
            },
            || !self.stop.load(Ordering::SeqCst) && self.shared.sound_moves(),
        );
        if self.stop.load(Ordering::SeqCst) || !self.shared.sound_moves() || self.speaker_chosen() {
            return;
        }
        let moved = own.and_then(|_| route::Route::start()).and_then(|route| {
            let sink = route.sink.clone();
            // Held from here, so that a failure leaves it as any route is left.
            self.route = Some(route);
            let monitor = wait_for_monitor(&sink)?;
            // The default moves only once the device's output delivers sound.
            if !self.capture(&sink, monitor) {
                return Err("Could not capture the device's output".into());
            }
            // The request can be withdrawn while the monitor is starting.
            if self.stop.load(Ordering::SeqCst) || !self.shared.sound_moves() {
                return Err("Device-only playback was cancelled".into());
            }
            let route = self.route.as_mut().ok_or("Audio helper exited")?;
            if let Err(error) = route.activate() {
                // The desktop can already see the new output while its
                // helper is still confirming the switch. A speaker change
                // in that interval gets the same handoff as a later one.
                if route.exited() || !self.handoff(&sink).is_ok_and(|chosen| chosen == sink) {
                    return Err(error);
                }
            }
            Ok(())
        });
        match moved {
            Ok(()) => {
                tracing::info!(output = %self.captured, "Playback moved to the device");
                self.elsewhere = 0;
            }
            Err(error) => {
                tracing::warn!(%error, "Could not move playback to the device; the PC plays too");
                self.plays_too = true;
                self.leave();
            }
        }
    }

    /// Gives the route back, if there is one, and follows the default. The
    /// audio thread first captures the output that the give-back returns to,
    /// so it never reads the route's output as that goes away.
    fn leave(&mut self) {
        if let Some(route) = &self.route {
            let next = match route::default_sink() {
                Ok(sink) if sink == route.sink => route.original(),
                // The desktop can change its choice before the helper
                // even finishes acknowledging activation.
                Ok(sink) if !restore::is_route_sink(&sink) => {
                    if route.original().is_some_and(|original| original != sink) {
                        self.remember_speaker();
                    }
                    Some(sink)
                }
                _ => None,
            };
            if let Some(next) = next {
                self.capture_if_changed(&next);
            }
        }
        // Dropping the route gives back what its helper left.
        self.route = None;
        self.follow_default();
    }

    /// Has the audio thread capture `sink`. False if it couldn't, and then
    /// it captures what it did.
    fn capture(&mut self, sink: &str, monitor: String) -> bool {
        let (done, answer) = mpsc::sync_channel(1);
        // Usually within a few 40 ms reads.
        let until = Instant::now() + Duration::from_secs(3);
        let change = Change {
            sink: sink.to_owned(),
            monitor,
            until,
            done,
        };
        // A little past `until`, so that a yes is never missed.
        let captured = self.changes.send(change).is_ok()
            && answer.recv_timeout(
                until.saturating_duration_since(Instant::now()) + Duration::from_secs(1),
            ) == Ok(true);
        if captured {
            self.captured = sink.to_owned();
        }
        captured
    }

    fn follow_default(&mut self) {
        // Without a default, or while it can't be read, the next look tries.
        let Ok(sink) = route::default_sink() else {
            return;
        };
        // Nor a route given back meanwhile: its output goes away.
        if !restore::is_route_sink(&sink) {
            self.capture_if_changed(&sink);
        }
    }

    fn capture_if_changed(&mut self, sink: &str) {
        if sink == self.captured {
            return;
        }
        match wait_for_monitor(sink) {
            Ok(monitor) => {
                self.capture(sink, monitor);
            }
            Err(error) => tracing::debug!(%error, output = %sink, "No monitor to capture yet"),
        }
    }

    // A hotplug can briefly publish the former speaker. Keep the device
    // output alive until the new monitor has had a chance to open, then
    // check what the desktop actually chose. Never set the default here.
    fn handoff(&mut self, device: &str) -> AudioResult<String> {
        self.follow_default();
        let chosen = route::default_sink()?;
        if chosen == device {
            self.capture_if_changed(device);
        }
        Ok(chosen)
    }

    fn look(&mut self) {
        let Ok(sink) = route::default_sink() else {
            return;
        };
        let Some(route) = &self.route else {
            return self.follow_default();
        };
        if sink != route.sink {
            let device = route.sink.clone();
            let Ok(sink) = self.handoff(&device) else {
                return;
            };
            if restore::is_route_sink(&sink) {
                // Ours again or another capture handing back its route.
                return;
            }
            tracing::info!(output = %sink, "Another audio output was chosen; the PC plays too");
            self.remember_speaker();
            self.route = None;
            return self.follow_default();
        }
        // A previous handoff could not read the final choice, or the
        // device monitor was still starting when it was chosen again.
        if self.captured != sink {
            return self.capture_if_changed(&sink);
        }
        let elsewhere = route::pactl(&["-f", "json", "list", "sinks"]).and_then(|sinks| {
            let inputs = route::pactl(&["-f", "json", "list", "sink-inputs"])?;
            playing_elsewhere(&sinks, &inputs, &route.sink)
        });
        if let Ok(elsewhere) = elsewhere {
            if elsewhere != self.elsewhere && elsewhere > 0 {
                tracing::info!(
                    programs = elsewhere,
                    "Programs set to play on another output keep playing there, not on the device"
                );
            }
            self.elsewhere = elsewhere;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a disposable PulseAudio null sink"]
    fn monitor_delivers_output() {
        assert_eq!(std::env::var("ETERNAL_TEST_AUDIO").as_deref(), Ok("null"));
        let mut output = Capture::open(&route::default_sink().unwrap()).unwrap();
        assert!(output.name.ends_with(".monitor"));
        let signal =
            gst::parse::launch("audiotestsrc is-live=true ! audioconvert ! pulsesink").unwrap();
        signal.set_state(gst::State::Playing).unwrap();
        let heard = (0..150).any(|_| {
            output
                .read()
                .unwrap()
                .is_some_and(|b| b.samples.iter().any(|v| v.abs() > 0.02))
        });
        signal.set_state(gst::State::Null).unwrap();
        assert!(heard);
    }

    #[test]
    fn programs_on_other_outputs_are_counted_and_paused_ones_are_not() {
        let sinks =
            r#"[{"index":3,"name":"speaker"},{"index":9,"name":"eternal_monitor_5_0000abcd"}]"#;
        let inputs = r#"[
            {"index":1,"sink":9,"corked":false},
            {"index":2,"sink":3,"corked":false},
            {"index":4,"sink":3,"corked":true},
            {"index":5,"sink":7,"corked":false}
        ]"#;
        assert_eq!(
            playing_elsewhere(sinks, inputs, "eternal_monitor_5_0000abcd").unwrap(),
            2
        );
        assert_eq!(playing_elsewhere(sinks, "[]", "speaker").unwrap(), 0);
        assert!(playing_elsewhere("not json", inputs, "speaker").is_err());
    }

    /// Reads until `done`, as the audio thread would.
    fn read_until(output: &mut Output, what: &str, mut done: impl FnMut(&Output) -> bool) {
        let until = Instant::now() + Duration::from_secs(10);
        while !done(output) {
            assert!(Instant::now() < until, "{what}");
            output.read().unwrap();
        }
    }

    /// Reads for a while, as the audio thread would.
    fn read_for(output: &mut Output, time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            output.read().unwrap();
        }
    }

    /// The capture is a route's, and the server publishes it as the default.
    fn routed(output: &Output) -> bool {
        restore::is_route_sink(&output.name)
            && route::default_sink().is_ok_and(|sink| sink == output.name)
    }

    /// A session whose device plays the sound and the PC doesn't.
    fn device_only() -> SharedControl {
        let (shared, id) =
            crate::transport::test_session(eternal_wire::v2::control::FEATURE_WANTS_AUDIO);
        shared.running.store(true, Ordering::SeqCst);
        *shared.device_plays.lock() = Some((id, true));
        shared.computer_plays_too.store(false, Ordering::SeqCst);
        assert!(shared.sound_moves());
        shared
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh provides a private sound server and host"]
    fn a_return_to_the_device_during_a_speaker_change_keeps_the_route() {
        use route::tests::*;
        on_test_speaker();
        let shared = device_only();
        let mut output = Output::open(shared.clone()).unwrap();
        read_until(&mut output, "the sound moves to the device", routed);
        let device = output.name.clone();

        // The desktop can change its mind while the audio thread is opening
        // the speaker's monitor. Stop at that request so neither a fast
        // monitor nor a slow desktop can miss the handoff.
        set_default(SPEAKER);
        let change = output
            .changes
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(8))
            .unwrap();
        assert_eq!(change.sink, SPEAKER);
        let speaker = Capture::start(change.monitor.clone()).unwrap();
        set_default(&device);
        output.next = Some((speaker, change));
        read_until(&mut output, "the first monitor opens", |o| {
            o.name == SPEAKER
        });
        read_until(&mut output, "the original route stays active", |o| {
            o.name == device && routed(o)
        });
        assert_eq!(shared.linux_playback.lock().speaker_session, None);
        drop(output);
        plays_on(SPEAKER);
        assert!(!loaded(&device));
        assert!(notes().is_empty());
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh provides a private sound server and host"]
    fn a_speaker_picked_by_hand_or_plugged_in_stays() {
        use route::tests::*;
        on_test_speaker();
        let headphones = Plugged::new("test_headphones");
        plays_on(SPEAKER);
        let shared = device_only();
        let mut output = Output::open(shared.clone()).unwrap();
        let tone = Tone::play();
        let mut speaker = Capture::meter(SPEAKER).unwrap();
        read_until(&mut output, "the sound moves to the device", routed);
        let route_sink = output.name.clone();
        let mut device = Capture::meter(&route_sink).unwrap();
        assert!(hears(&mut device), "the device hears the tone");
        assert!(quiet(&mut speaker), "the PC is silent");
        drop(device);
        // Plugged in while the sound is on the device, it doesn't take over.
        let usb = Plugged::new("test_usb");
        read_for(&mut output, Follow::LOOK_EVERY * 2);
        assert_eq!(route::default_sink().unwrap(), route_sink);
        drop(usb);
        set_default("test_headphones");
        read_until(
            &mut output,
            "the capture follows the speaker picked by hand",
            // The capture changes before the helper is allowed to release
            // its sink. Observe both halves of that handoff.
            |o| o.name == "test_headphones" && !loaded(&route_sink) && notes().is_empty(),
        );
        assert!(!loaded(&route_sink));
        assert!(notes().is_empty());
        // Both play now, and the sound never moves back by itself.
        read_for(&mut output, Follow::LOOK_EVERY * 2);
        assert_eq!(output.name, "test_headphones");
        assert_eq!(route::default_sink().unwrap(), "test_headphones");
        assert!(notes().is_empty());
        assert!(
            !shared.computer_plays_too.load(Ordering::SeqCst),
            "the user's choice stays as it was saved"
        );
        drop(output);
        assert_eq!(route::default_sink().unwrap(), "test_headphones");
        drop(tone);
        // Capture can restart with no programs playing. That changes
        // neither the viewer session nor the newly selected output.
        let mut replacement = Output::open(shared.clone()).unwrap();
        read_for(&mut replacement, Follow::LOOK_EVERY * 2);
        assert_eq!(replacement.name, "test_headphones");
        assert_eq!(route::default_sink().unwrap(), "test_headphones");
        assert!(notes().is_empty());
        // Both changes can reach the app between two polls of the output.
        shared.set_computer_plays_too(true);
        shared.set_computer_plays_too(false);
        read_until(&mut replacement, "a new preference moves the sound", routed);
        drop(replacement);
        plays_on("test_headphones");
        set_default(SPEAKER);
        drop(headphones);
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh provides a private sound server and host"]
    fn a_new_speaker_survives_an_immediate_capture_restart() {
        use route::tests::*;
        on_test_speaker();
        let headphones = Plugged::new("test_headphones");
        plays_on(SPEAKER);
        let shared = device_only();
        let mut output = Output::open(shared.clone()).unwrap();
        read_until(&mut output, "the sound moves to the device", routed);
        set_default("test_headphones");
        drop(output);
        assert_eq!(
            shared.linux_playback.lock().speaker_session,
            shared.session.lock().audio_session_id()
        );
        let mut next = Output::open(shared.clone()).unwrap();
        read_for(&mut next, Follow::LOOK_EVERY * 2);
        assert_eq!(next.name, "test_headphones");
        plays_on("test_headphones");
        assert!(notes().is_empty());
        drop(next);
        set_default(SPEAKER);
        drop(headphones);
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh stops and starts the sound server"]
    fn the_same_audio_session_survives_a_server_restart() {
        use route::tests::*;
        on_test_speaker();
        let shared = device_only();
        shared.computer_plays_too.store(true, Ordering::SeqCst);
        let mut output = Output::open(shared.clone()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while output.read().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the monitor never started");
        }
        stop_server();
        let previous = output.capture.name.clone();
        read_for(&mut output, Duration::from_millis(400));
        let restart = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(450));
            start_server();
        });
        // A second open has to wait for the server and the default.
        let mut next = Output::open(shared).unwrap();
        restart.join().unwrap();
        let tone = Tone::play();
        assert!(hears(&mut next.capture), "late default did not start");
        drop(next);
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(
                Instant::now() < deadline,
                "same-name monitor did not recover"
            );
            if output
                .read()
                .unwrap()
                .is_some_and(|block| block.samples.iter().any(|v| v.abs() > 0.01))
            {
                break;
            }
        }
        assert_eq!(output.capture.name, previous);
        drop(tone);
        drop(output);
        plays_on(SPEAKER);
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh provides a private sound server and host"]
    fn the_pc_plays_again_when_the_helper_dies_and_the_choice_stays() {
        use route::tests::*;
        on_test_speaker();
        let shared = device_only();
        let mut output = Output::open(shared.clone()).unwrap();
        read_until(&mut output, "the sound moves to the device", routed);
        let first = output.name.clone();
        kill(helper_of(&first));
        read_until(&mut output, "the capture follows the speaker", |o| {
            o.name == SPEAKER && !loaded(&first) && notes().is_empty()
        });
        plays_on(SPEAKER);
        assert!(!loaded(&first));
        assert!(notes().is_empty());
        // Both play until the user lets the PC play and wants it silent again.
        read_for(&mut output, Follow::LOOK_EVERY * 2);
        assert_eq!(output.name, SPEAKER);
        assert!(notes().is_empty());
        assert!(!shared.computer_plays_too.load(Ordering::SeqCst));
        // Both changes can reach the app between two polls of the output.
        shared.set_computer_plays_too(true);
        shared.set_computer_plays_too(false);
        read_until(&mut output, "the sound moves again", |o| {
            routed(o) && o.name != first
        });
        drop(output);
        plays_on(SPEAKER);
        assert!(notes().is_empty());
    }

    #[test]
    #[ignore = "scripts/test-linux-media.sh provides a private sound server and host"]
    fn a_new_capture_waits_for_the_last_to_give_its_route_back() {
        use route::tests::*;
        on_test_speaker();
        // The last capture's route, still the default as the next one opens,
        // given back a little later on another thread, as an ending audio
        // stage does.
        let last = moved();
        let gone = last.sink.clone();
        let ending = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(last);
        });
        let shared = device_only();
        let mut output = Output::open(shared.clone()).unwrap();
        assert_ne!(output.name, gone, "never the output about to go");
        read_until(&mut output, "the sound moves to the new route", |o| {
            routed(o) && o.name != gone
        });
        ending.join().unwrap();
        assert!(!loaded(&gone));
        assert_eq!(notes().len(), 1);
        assert_eq!(
            notes()[0].original,
            SPEAKER,
            "moved from the PC's own output"
        );
        assert!(!shared.computer_plays_too.load(Ordering::SeqCst));
        drop(output);
        plays_on(SPEAKER);
        assert!(notes().is_empty());
    }
}
