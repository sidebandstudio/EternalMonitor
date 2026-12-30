//! Capture a sink's monitor through PulseAudio or PipeWire-Pulse. Never
//! open a generic source, which may silently select a microphone.
use super::{
    resample::{PcmBlock, PcmFormat},
    AudioResult,
};
use gstreamer_app::{gst, prelude::*, AppSink};
mod route;
pub use route::run_router_if_requested;

use crate::control::SharedControl;
use std::sync::atomic::Ordering;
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
        gst::init()?;
        let name = wait_for_monitor(sink)?;
        let pipeline=gst::parse::launch("pulsesrc name=output buffer-time=40000 latency-time=10000 ! audioconvert ! audioresample ! audio/x-raw,format=F32LE,layout=interleaved,channels=2,rate=48000 ! appsink name=pcm max-buffers=4 drop=true sync=false")?
            .downcast::<gst::Pipeline>().map_err(|_|"Missing loopback pipeline")?;
        pipeline
            .by_name("output")
            .ok_or("Missing PulseAudio source")?
            .set_property("device", &name);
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
        if let Some(bus) = self.pipeline.bus() {
            while let Some(msg) = bus.pop() {
                match msg.view() {
                    gst::MessageView::Error(e) => return Err(e.error().into()),
                    gst::MessageView::Eos(_) => return Err("Audio output closed".into()),
                    _ => (),
                }
            }
        }
        let Some(sample) = self.sink.try_pull_sample(gst::ClockTime::from_mseconds(40)) else {
            return Ok(None);
        };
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
        Ok(Some(PcmBlock {
            format: PcmFormat::STEREO_48K,
            samples,
            capture_ts_us: crate::clock::host_now_us().saturating_sub(span),
            discontinuity: buffer.flags().contains(gst::BufferFlags::DISCONT),
        }))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

pub(super) struct Output {
    pub name: String,
    capture: Capture,
    route: Option<route::Route>,
    shared: SharedControl,
    checked: Instant,
}

impl Output {
    pub fn open(shared: SharedControl) -> AudioResult<Self> {
        let sink = route::default_sink()?;
        let capture = Capture::open(&sink)?;
        Ok(Self {
            name: sink,
            capture,
            route: None,
            shared,
            checked: Instant::now(),
        })
    }

    fn change(&mut self, sink: String) -> AudioResult<()> {
        let capture = Capture::open(&sink)?;
        self.capture = capture;
        self.name = sink;
        self.checked = Instant::now();
        Ok(())
    }

    pub fn read(&mut self) -> AudioResult<Option<PcmBlock>> {
        // Never mute the speaker sink. Some Linux audio servers apply that
        // mute to its monitor as well. Only move sound after this specific
        // device has acknowledged it is playing audio.
        if self.shared.sound_moves() != self.route.is_some() {
            if self.route.take().is_some() {
                self.change(route::default_sink()?)?;
            } else {
                let moved = (|| -> AudioResult<_> {
                    let mut route = route::Route::start()?;
                    let capture = Capture::open(&route.sink)?;
                    route.activate()?;
                    self.name = route.sink.clone();
                    self.capture = capture;
                    self.route = Some(route);
                    self.checked = Instant::now();
                    Ok(())
                })();
                if let Err(error) = moved {
                    tracing::warn!(%error, "Could not move playback to the device");
                    self.shared.computer_plays_too.store(true, Ordering::SeqCst);
                }
            }
        } else if self.checked.elapsed() > Duration::from_secs(2) {
            self.checked = Instant::now();
            if let Ok(sink) = route::default_sink() {
                if sink != self.name {
                    // A manual speaker change wins. Never move it back.
                    if self.route.take().is_some() {
                        self.shared.computer_plays_too.store(true, Ordering::SeqCst);
                    }
                    self.change(sink)?;
                }
            }
        }
        self.capture.read()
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
}
