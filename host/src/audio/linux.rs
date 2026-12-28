//! Capture a sink's monitor through PulseAudio or PipeWire-Pulse. Never
//! open a generic source, which may silently select a microphone.
use super::{
    resample::{PcmBlock, PcmFormat},
    AudioResult,
};
use gstreamer_app::{gst, prelude::*, AppSink};
use std::process::Command;

fn monitor() -> AudioResult<String> {
    let name = Command::new("pactl").arg("get-default-sink").output()?;
    let sink = std::str::from_utf8(&name.stdout)?.trim();
    if !name.status.success() || sink.is_empty() {
        return Err("No default audio output".into());
    }
    let list = Command::new("pactl")
        .args(["-f", "json", "list", "sinks"])
        .output()?;
    let sinks: Vec<serde_json::Value> = serde_json::from_slice(&list.stdout)?;
    sinks
        .iter()
        .find(|s| s["name"] == sink)
        .and_then(|s| s["monitor_source"].as_str())
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "The audio output has no monitor source".into())
}

pub(super) struct Output {
    pipeline: gst::Pipeline,
    sink: AppSink,
    pub name: String,
}

impl Output {
    pub fn open() -> AudioResult<Self> {
        gst::init()?;
        let name = monitor()?;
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

impl Drop for Output {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a disposable PulseAudio null sink"]
    fn monitor_delivers_output() {
        assert_eq!(std::env::var("ETERNAL_TEST_AUDIO").as_deref(), Ok("null"));
        let mut output = Output::open().unwrap();
        assert!(output.name.ends_with(".monitor"));
        let signal = gst::parse::launch(
            "audiotestsrc is-live=true num-buffers=60 ! audioconvert ! pulsesink",
        )
        .unwrap();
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
