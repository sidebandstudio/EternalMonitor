//! Offer a PipeWire source only to the desktop session running this host.
//! Keep the same node silent between shares. Removing a chosen input on
//! Mute or Stop could make a call app switch to a physical microphone.
use super::{
    dynamics::Dynamics, CheckResult, Found, Meter, OutputBuffer, OutputGate, Problem, MAX_AGE,
    SAMPLES,
};
use crate::pipewire_loop::Entered;
use parking_lot::Mutex;
use pipewire as pw;
use pw::{
    context::ContextRc,
    core::PW_ID_CORE,
    loop_::Timeout,
    properties::properties,
    spa::{
        param::audio::{AudioFormat, AudioInfoRaw, MAX_CHANNELS},
        pod::{serialize::PodSerializer, Object, Pod, Value},
        sys,
        utils::Direction,
    },
    stream::{Stream, StreamFlags, StreamRc, StreamState},
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

type Error = Box<dyn std::error::Error + Send + Sync>;
const STRIDE: usize = size_of::<f32>();
pub(crate) const LINUX_DEVICE: &str = if crate::build_identity::DEVELOPER {
    "EternalMonitor Dev Microphone"
} else {
    "EternalMonitor Microphone"
};
pub(crate) const NAME: &str = if crate::build_identity::DEVELOPER {
    "eternal_monitor_dev_microphone"
} else {
    "eternal_monitor_microphone"
};

#[derive(Default)]
pub(crate) struct LinuxSource(Mutex<Option<Node>>);

impl LinuxSource {
    pub(crate) fn check(&self) -> CheckResult {
        if !MicOutput::runtime_installed() {
            return Ok(Found::Nothing);
        }
        let feed = self.feed()?;
        Ok(if feed.muted.load(Ordering::Relaxed) {
            Found::Muted
        } else {
            Found::Ready
        })
    }

    fn feed(&self) -> Result<Arc<Feed>, (Problem, String)> {
        let mut node = self.0.lock();
        if !node.as_ref().is_some_and(Node::running) {
            node.take();
            *node = Some(Node::start()?);
        }
        Ok(node.as_ref().unwrap().feed.clone())
    }

    pub(crate) fn open(&self, gate: Arc<OutputGate>) -> Result<MicOutput, String> {
        let feed = self.feed().map_err(|(_, error)| error)?;
        let buffer = Arc::new(OutputBuffer::new(gate));
        *feed.current.lock() = Some(buffer.clone());
        let mut dynamics = Dynamics::new();
        // The meter and limiter refer to the samples we write. Applications
        // and the desktop mixer can still change their own levels.
        dynamics.set_endpoint(Some(0.0));
        Ok(MicOutput {
            feed,
            buffer,
            dynamics,
            meter: Meter::default(),
            muted: false,
        })
    }
}

pub(crate) struct MicOutput {
    feed: Arc<Feed>,
    buffer: Arc<OutputBuffer>,
    dynamics: Dynamics,
    pub(crate) meter: Meter,
    pub(crate) muted: bool,
}

impl MicOutput {
    pub(crate) fn runtime_installed() -> bool {
        ["XDG_RUNTIME_DIR", "PIPEWIRE_RUNTIME_DIR", "PIPEWIRE_REMOTE"]
            .iter()
            .any(|var| std::env::var_os(var).is_some_and(|v| !v.is_empty()))
    }

    pub(crate) fn push(&mut self, pcm: &[u8], received: Instant) -> Result<(), String> {
        if pcm.len() != 2 * SAMPLES {
            return Err("Expected 441 mono i16 samples".into());
        }
        if self.feed.closed.load(Ordering::Acquire) {
            return Err("PipeWire microphone disconnected".into());
        }
        if received.elapsed() > MAX_AGE {
            return Ok(());
        }
        self.muted = self.feed.muted.load(Ordering::Relaxed);
        let mut frame = [0.0; SAMPLES];
        for (value, pair) in frame.iter_mut().zip(pcm.as_chunks::<2>().0) {
            *value = f32::from(i16::from_le_bytes(*pair)) / 32768.0;
        }
        self.dynamics.process_at(&mut frame, received);
        self.meter.note(&frame, self.dynamics.levels());
        self.buffer.push(frame, received)
    }
}

impl Drop for MicOutput {
    fn drop(&mut self) {
        self.buffer.gate.stop();
        let mut current = self.feed.current.lock();
        if current
            .as_ref()
            .is_some_and(|b| Arc::ptr_eq(b, &self.buffer))
        {
            *current = None;
        }
    }
}

#[derive(Default)]
struct Feed {
    current: Mutex<Option<Arc<OutputBuffer>>>,
    closed: AtomicBool,
    muted: AtomicBool,
}

impl Feed {
    fn fill(&self, stream: &Stream, scratch: &mut [f32]) {
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return;
        };
        let frames = match buffer.requested() {
            0 => SAMPLES,
            n => n.min(scratch.len() as u64) as usize,
        };
        let Some(plane) = buffer.datas_mut().first_mut() else {
            return;
        };
        let bytes = if let Some(data) = plane.data() {
            let samples = &mut scratch[..frames.min(data.len() / STRIDE)];
            let current = self.current.try_lock().and_then(|guard| guard.clone());
            if let Some(source) = &current {
                source.render(samples, Instant::now());
            } else {
                samples.fill(0.0);
            }
            let used = samples.len() * STRIDE;
            let out = &mut data[..used];
            for (dst, sample) in out.as_chunks_mut::<STRIDE>().0.iter_mut().zip(samples) {
                *dst = sample.to_le_bytes();
            }
            if self.muted.load(Ordering::Relaxed)
                || self.closed.load(Ordering::Acquire)
                || current.is_some_and(|source| source.gate.stopped.load(Ordering::Acquire))
            {
                out.fill(0);
            }
            used
        } else {
            0
        };
        let chunk = plane.chunk_mut();
        *chunk.offset_mut() = 0;
        *chunk.stride_mut() = STRIDE as i32;
        *chunk.size_mut() = bytes as u32;
    }
}

struct Node {
    feed: Arc<Feed>,
    worker: thread::JoinHandle<()>,
}

impl Node {
    fn running(&self) -> bool {
        !self.feed.closed.load(Ordering::Acquire) && !self.worker.is_finished()
    }

    fn start() -> Result<Self, (Problem, String)> {
        let (ready, answer) = mpsc::channel();
        let feed = Arc::new(Feed::default());
        let state = feed.clone();
        let worker = thread::Builder::new()
            .name("pipewire-mic".into())
            .spawn(move || {
                let result = serve(state.clone(), &ready);
                state.closed.store(true, Ordering::Release);
                if let Err(error) = result {
                    let _ = ready.send(Err(error.to_string()));
                    tracing::warn!(%error, "PipeWire microphone ended");
                }
            })
            .map_err(|e| (Problem::Driver, e.to_string()))?;
        let node = Self { feed, worker };
        answer
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| {
                (
                    Problem::Recording,
                    "PipeWire did not publish the microphone".into(),
                )
            })?
            .map_err(|e| (Problem::Playback, e))?;
        Ok(node)
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        // No waiting on the transport or GUI. The loop polls this flag
        // even with no sound server activity and owns its entire stream.
        self.feed.closed.store(true, Ordering::Release);
    }
}

fn format() -> Result<Vec<u8>, Error> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_rate(44_100);
    info.set_channels(1);
    let mut position = [0; MAX_CHANNELS];
    position[0] = sys::SPA_AUDIO_CHANNEL_MONO;
    info.set_position(position);
    let object = Object {
        type_: sys::SPA_TYPE_OBJECT_Format,
        id: sys::SPA_PARAM_EnumFormat,
        properties: info.into(),
    };
    Ok(
        PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(object))
            .map_err(|e| format!("PipeWire microphone format: {e:?}"))?
            .0
            .into_inner(),
    )
}

fn serve(feed: Arc<Feed>, ready: &mpsc::Sender<Result<(), String>>) -> Result<(), Error> {
    let main = Entered::new()?;
    let core = ContextRc::new(&main.0, None)?.connect_rc(None)?;
    let _errors = core
        .add_listener_local()
        .error({
            let feed = feed.clone();
            move |id, _, _, _| {
                if id == PW_ID_CORE {
                    feed.closed.store(true, Ordering::Release);
                }
            }
        })
        .register();
    let stream = StreamRc::new(
        core,
        LINUX_DEVICE,
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CLASS => "Audio/Source",
            *pw::keys::NODE_NAME => NAME,
            *pw::keys::NODE_DESCRIPTION => LINUX_DEVICE,
            *pw::keys::NODE_ALWAYS_PROCESS => "true",
            *pw::keys::NODE_LATENCY => "441/44100",
            *pw::keys::PRIORITY_SESSION => "1",
            *pw::keys::AUDIO_CHANNELS => "1",
            "node.virtual" => "true",
            "audio.position" => "[ MONO ]",
        },
    )?;
    let listener = stream
        .add_local_listener_with_user_data(feed.clone())
        .control_info(|_, feed, id, control| {
            if id == sys::SPA_PROP_mute {
                // SAFETY: PipeWire owns the control and its n_values floats
                // for the duration of the callback. Copy only the mute bit.
                if let Some(c) = unsafe { control.as_ref() } {
                    if c.n_values == 1 && !c.values.is_null() {
                        feed.muted
                            .store(unsafe { *c.values } != 0.0, Ordering::Relaxed);
                    }
                }
            }
        })
        .process({
            let mut samples = [0.0; 4096];
            move |stream, feed| feed.fill(stream, &mut samples)
        })
        .register()?;
    let bytes = format()?;
    stream.connect(
        Direction::Output,
        None,
        StreamFlags::MAP_BUFFERS,
        &mut [Pod::from_bytes(&bytes).ok_or("Invalid PipeWire audio format")?],
    )?;
    let mut published = false;
    while !feed.closed.load(Ordering::Acquire) {
        let status = main.iterate(Timeout::Finite(Duration::from_millis(20)));
        if status < 0 && status != -libc::EINTR {
            return Err(std::io::Error::from_raw_os_error(-status).into());
        }
        match stream.state() {
            StreamState::Error(e) => return Err(e.into()),
            StreamState::Unconnected => return Err("The PipeWire microphone disconnected".into()),
            StreamState::Paused | StreamState::Streaming
                if !published && stream.node_id() != u32::MAX =>
            {
                ready.send(Ok(()))?;
                published = true;
            }
            _ => {}
        }
    }
    drop(listener);
    stream.disconnect()?;
    Ok(())
}
