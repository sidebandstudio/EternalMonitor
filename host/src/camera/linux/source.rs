//! The camera's own PipeWire node, on a thread of its own. It offers exactly
//! the sizes of [`SIZES`], and a viewer chooses one. GStreamer's pipewiresink
//! offers only the one size of its fixed caps, so the node is PipeWire's.
//!
//! The source handles link changes and queues buffers on one thread. A
//! reported reader change invalidates the cached picture and pending draws.
//! A registry round trip cannot retract buffers already handed to the graph.
use super::Graph;
use crate::camera::{Program, SIZES};
use crate::pipewire_loop::Entered;
use eternal_wire::camera::feed::{Size, FRAMES_PER_SECOND, STALE_AFTER_MS};
use parking_lot::Mutex;
use pipewire as pw;
use pw::{
    context::ContextRc,
    core::{CoreRc, PW_ID_CORE},
    link::{Link, LinkListener, LinkState},
    loop_::Timeout,
    properties::properties,
    spa::{
        param::{
            format::{FormatProperties as Key, MediaSubtype, MediaType},
            video::{VideoFormat, VideoInfoRaw},
            ParamType,
        },
        pod::{self, serialize::PodSerializer, ChoiceValue, Object, Pod, Property, Value},
        sys,
        utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Id, Rectangle, SpaTypes},
    },
    stream::{Stream, StreamFlags, StreamRc, StreamState},
    types::ObjectType,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr::NonNull,
    rc::Rc,
    sync::{mpsc, Arc},
    thread::JoinHandle,
    time::{Duration, Instant},
};

type Error = Box<dyn std::error::Error + Send + Sync>;
/// When a picture was drawn and which negotiated size it used.
type PictureStamp = (Instant, usize);

/// A picture older than this is not shown: black is.
const STALE: Duration = Duration::from_millis(STALE_AFTER_MS);
/// How long a node that ends waits for PipeWire to have removed it.
const GONE_WITHIN: Duration = Duration::from_secs(1);

/// What the camera's thread and the PipeWire thread share.
#[derive(Default)]
pub(super) struct Shared {
    /// Which of [`SIZES`] the viewers chose, while they have one.
    pub size: Option<usize>,
    /// Everything that reads the node.
    pub viewers: Vec<Program>,
    /// The newest picture. Gone whenever the viewers or their size change.
    pub picture: Option<Picture>,
    /// Why the node stopped. It then has no viewers and wants nothing.
    pub error: Option<String>,
    /// The node's PipeWire id, once it has one.
    pub node: Option<u32>,
    /// A new generation even when a viewer leaves and returns under the
    /// same id or the format switches away and back during a draw.
    pub revoked: u64,
}

impl Shared {
    /// These read the node now.
    pub fn heard(&mut self, viewers: Vec<Program>) {
        if self.error.is_none() && self.viewers != viewers {
            // Do not queue another picture approved for the previous set.
            self.viewers = viewers;
            self.revoke();
        }
    }

    /// The viewers chose this size, or none any more.
    pub fn chose(&mut self, size: Option<usize>) {
        if self.error.is_none() {
            self.size = size;
        }
        self.revoke();
    }

    /// Nothing shown so far goes out again.
    pub fn revoke(&mut self) {
        if self.picture.take().is_some() {
            crate::camera::lock(&crate::camera::DELIVERY).clear();
        }
        self.revoked = self.revoked.wrapping_add(1);
    }

    /// The node stopped: nobody reads it, and it wants no pictures.
    pub fn fail(&mut self, error: String) {
        self.error.get_or_insert(error);
        self.viewers.clear();
        self.size = None;
        self.revoke();
    }
}

pub(super) struct Picture {
    /// Which of [`SIZES`].
    pub size: usize,
    pub at: Instant,
    /// NV12, BT.709, 16 to 235, rows without padding.
    pub pixels: Vec<u8>,
}

pub(super) struct Source {
    pub shared: Arc<Mutex<Shared>>,
    name: String,
    running: Option<Running>,
}

struct Running {
    quit: pw::channel::Sender<()>,
    thread: JoinHandle<()>,
}

impl Source {
    /// Publishes a node with this name, and returns once PipeWire has it.
    pub fn open(name: String) -> Result<Self, Error> {
        let mut source = Self {
            shared: Arc::default(),
            name,
            running: None,
        };
        source.start()?;
        Ok(source)
    }

    /// Ends the node, and publishes a new one under the same name once
    /// PipeWire removed the old one. What is shared starts over.
    pub fn restart(&mut self) -> Result<(), Error> {
        self.stop();
        *self.shared.lock() = Shared::default();
        self.start()
            .inspect_err(|error| self.shared.lock().fail(error.to_string()))
    }

    fn start(&mut self) -> Result<(), Error> {
        pw::init();
        let (quit, quit_here) = pw::channel::channel();
        let (ready, is_ready) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("camera-pipewire".into())
            .spawn({
                let (shared, name) = (self.shared.clone(), self.name.clone());
                move || {
                    if let Err(error) = run(&name, &shared, quit_here, &ready) {
                        shared.lock().fail(error.to_string());
                        let _ = ready.send(Err(error));
                    }
                }
            })?;
        match is_ready.recv() {
            Ok(Ok(())) => {
                self.running = Some(Running { quit, thread });
                Ok(())
            }
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                Err("The PipeWire camera ended".into())
            }
        }
    }

    /// Returns once the node is gone.
    fn stop(&mut self) {
        if let Some(Running { quit, thread }) = self.running.take() {
            let _ = quit.send(());
            if thread.join().is_err() {
                tracing::error!("The PipeWire camera's thread failed");
            }
        }
    }

    /// Only what is shared, without PipeWire.
    #[cfg(test)]
    pub fn detached() -> Self {
        Self {
            shared: Arc::default(),
            name: String::new(),
            running: None,
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A link the node watches. The listener goes before its proxy.
struct Watched {
    listener: LinkListener,
    link: Link,
}

/// What only the PipeWire thread has.
struct Node {
    shared: Arc<Mutex<Shared>>,
    /// At most one live frame per completed registry round trip. A change
    /// observed between the request and fill invalidates that cycle.
    permitted: Cell<Option<u64>>,
    /// The generation of any live picture that might still be queued.
    queued_for: Cell<Option<u64>>,
    /// Counts the buffers sent.
    sent: Cell<u64>,
}

impl Node {
    fn withdraw(&self, stream: &Stream, generation: u64) -> Result<(), Error> {
        if self.queued_for.get().is_none_or(|sent| sent == generation) {
            return Ok(());
        }
        self.queued_for.set(None);
        let streaming = matches!(stream.state(), StreamState::Streaming);
        stream.flush(false)?;
        // PipeWire 1.0 treats Flush as Pause. It won't request another
        // frame until the stream is activated again. Only restart a stream
        // that the flush itself paused. Never change an idle viewer's state.
        if streaming && matches!(stream.state(), StreamState::Paused) {
            stream.set_active(false)?;
            stream.set_active(true)?;
        }
        Ok(())
    }
}

/// A 1.4 server can deliver an asynchronous trigger stream's buffers out
/// of order when a reader falls behind. Drive the graph ourselves there.
/// On 1.0 a driver connected through a newer client can stop after one
/// frame, so ask the server to schedule each frame on that graph instead.
pub(super) fn scheduling(server: &str) -> StreamFlags {
    let mut parts = server.split('.').map(|part| part.parse::<u32>().ok());
    let version = parts.next().flatten().zip(parts.next().flatten());
    if version.is_some_and(|version| version >= (1, 4)) {
        StreamFlags::DRIVER
    } else {
        StreamFlags::TRIGGER
    }
}

fn run(
    name: &str,
    shared: &Arc<Mutex<Shared>>,
    quit: pw::channel::Receiver<()>,
    ready: &mpsc::Sender<Result<(), Error>>,
) -> Result<(), Error> {
    let main = Entered::new()?;
    let core = ContextRc::new(&main.0, None)?.connect_rc(None)?;
    let running = Rc::new(Cell::new(true));
    let quit = quit.attach(main.0.loop_(), {
        let running = running.clone();
        move |()| running.set(false)
    });
    // The registry round trip below also gets the server version. The
    // client library may be newer than the server (e.g. a sandboxed app).
    let scheduling_mode = Rc::new(Cell::new(StreamFlags::TRIGGER));
    let retiring = Rc::new(RefCell::new(Vec::new()));
    let core_events = core
        .add_listener_local()
        .info({
            let mode = scheduling_mode.clone();
            move |info| mode.set(scheduling(info.version()))
        })
        .done({
            let retiring = retiring.clone();
            move |id, seq| {
                if id == PW_ID_CORE {
                    retiring.borrow_mut().retain(|(pending, _)| *pending != seq);
                }
            }
        })
        .error({
            let (shared, running) = (shared.clone(), running.clone());
            move |id, _, _, message| {
                if id == PW_ID_CORE {
                    shared.lock().fail(format!("PipeWire: {message}"));
                    running.set(false);
                }
            }
        })
        .register();
    let node = Rc::new(Node {
        shared: shared.clone(),
        permitted: Cell::new(None),
        queued_for: Cell::new(None),
        sent: Cell::new(0),
    });

    let stream = StreamRc::new(
        core.clone(),
        "EternalMonitor",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CLASS => "Video/Source",
            *pw::keys::MEDIA_ROLE => "Camera",
            *pw::keys::NODE_NAME => name,
            *pw::keys::NODE_DESCRIPTION => "EternalMonitor",
        },
    )?;
    // Who reads the node. A link counts from the moment it exists, and stops
    // counting once it failed.
    let registry = core.get_registry_rc()?;
    let graph = Rc::new(RefCell::new(Graph::connected()));
    let links = Rc::new(RefCell::new(HashMap::<u32, Watched>::new()));
    let publish: Rc<dyn Fn()> = Rc::new({
        let (graph, node, stream) = (graph.clone(), node.clone(), stream.downgrade());
        move || {
            let mut shared = node.shared.lock();
            let viewers = shared
                .node
                .map(|id| graph.borrow().consumers(id))
                .unwrap_or_default();
            let old = shared.revoked;
            shared.heard(viewers);
            if old == shared.revoked {
                return;
            }
            let generation = shared.revoked;
            drop(shared);
            // PipeWire registers a link before preparing it. On this same
            // core the registry event precedes the port's set_io that adds
            // the new reader to the data loop. Synchronously drain the old
            // output queue here, before dispatching the next event. A
            // periodic sync alone leaves a gap after the reply.
            node.permitted.set(None);
            if let Some(stream) = stream.upgrade() {
                if let Err(error) = node.withdraw(&stream, generation) {
                    node.shared.lock().fail(format!("PipeWire flush: {error}"));
                    let _ = stream.disconnect();
                }
            }
        }
    });
    let registry_events = registry
        .add_listener_local()
        .global({
            let (graph, links, publish) = (graph.clone(), links.clone(), publish.clone());
            let shared = shared.clone();
            let registry = registry.downgrade();
            move |global| {
                match global.type_ {
                    ObjectType::Node => {
                        let Some(props) = global.props else {
                            return;
                        };
                        let name = props.get(*pw::keys::NODE_NAME);
                        let serial = props.get(*pw::keys::OBJECT_SERIAL);
                        let (Some(name), Some(serial)) = (name, serial) else {
                            return;
                        };
                        let app = props.get(*pw::keys::APP_NAME);
                        graph.borrow_mut().node(global.id, name, serial, app);
                    }
                    ObjectType::Link => {
                        let end = |key: &str| global.props.as_ref()?.get(key)?.parse::<u32>().ok();
                        let output = end(*pw::keys::LINK_OUTPUT_NODE);
                        // Avoid subscribing to unrelated audio and video links.
                        // An unknown output still blocks pictures until resolved.
                        if let (Some(ours), Some(from)) = (shared.lock().node, output) {
                            if ours != from {
                                return;
                            }
                        }
                        graph.borrow_mut().link(
                            global.id,
                            output.unwrap_or(u32::MAX),
                            end(*pw::keys::LINK_INPUT_NODE).unwrap_or(u32::MAX),
                        );
                        let link = registry
                            .upgrade()
                            .and_then(|registry| registry.bind::<Link, _>(global).ok());
                        if let Some(link) = link {
                            let (graph, publish, id) = (graph.clone(), publish.clone(), global.id);
                            let listener = link
                                .add_listener_local()
                                .info(move |info| {
                                    if matches!(info.state(), LinkState::Error(_)) {
                                        graph.borrow_mut().remove(id);
                                    } else {
                                        graph.borrow_mut().link(
                                            id,
                                            info.output_node_id(),
                                            info.input_node_id(),
                                        );
                                    }
                                    publish();
                                })
                                .register();
                            let watched = Watched { listener, link };
                            links.borrow_mut().insert(global.id, watched);
                        }
                    }
                    _ => return,
                }
                publish();
            }
        })
        .global_remove({
            let (graph, links, publish) = (graph.clone(), links.clone(), publish.clone());
            let node = node.clone();
            let core = core.clone();
            move |id| {
                let mut shared = node.shared.lock();
                // Another program removed the node, whatever the stream says.
                if shared.node == Some(id) {
                    shared.fail("PipeWire removed the camera".into());
                }
                drop(shared);
                graph.borrow_mut().remove(id);
                if let Some(Watched { listener, link }) = links.borrow_mut().remove(&id) {
                    // A viewer can leave before the server processes our bind.
                    // Stop listening now, but keep the proxy until the reply.
                    // Destroying a failed bind before its remove_id reaches us
                    // sends Destroy for an unknown resource and kills the stream.
                    drop(listener);
                    match core.sync(0) {
                        Ok(seq) => retiring.borrow_mut().push((seq, link)),
                        Err(error) => node.shared.lock().fail(format!("PipeWire sync: {error}")),
                    }
                }
                publish();
            }
        })
        .register();

    // Check the new connection's registry before publishing. An interrupted
    // or timed-out shutdown must not produce two cameras on a restart.
    roundtrip(&main, &core)?;
    if graph.borrow().nodes.values().any(|(n, _)| n == name) {
        return Err("The previous camera is still registered".into());
    }
    let stream_events = stream
        .add_local_listener_with_user_data(node.clone())
        .state_changed({
            let publish = publish.clone();
            move |stream, node, _, state| {
                let mut shared = node.shared.lock();
                // PipeWire's invalid id, until the node is bound.
                let id = stream.node_id();
                if id != u32::MAX {
                    shared.node = Some(id);
                }
                match state {
                    StreamState::Error(error) => shared.fail(format!("PipeWire: {error}")),
                    StreamState::Unconnected => {
                        // Without a node nobody reads them, and they may be gone.
                        shared.fail("PipeWire disconnected the camera".into());
                    }
                    _ => {}
                }
                drop(shared);
                publish();
            }
        })
        .param_changed(|stream, node, id, param| {
            if id != ParamType::Format.as_raw() {
                return;
            }
            // No size counts until its buffers do.
            node.shared.lock().chose(None);
            let Some(param) = param else {
                return;
            };
            let Some(size) = chosen(param) else {
                tracing::warn!("A viewer chose a format the camera doesn't offer");
                return;
            };
            let set = buffers(SIZES[size]).and_then(|buffers| {
                let header = header()?;
                Ok(stream.update_params(&mut [pod(&buffers)?, pod(&header)?])?)
            });
            match set {
                Ok(()) => node.shared.lock().chose(Some(size)),
                Err(error) => {
                    tracing::warn!(%error, "The PipeWire camera can't make its buffers");
                }
            }
        })
        .process(|stream, node| fill(stream, node))
        .register()?;
    let formats = offer()?;
    stream.connect(
        Direction::Output,
        None,
        scheduling_mode.get() | StreamFlags::MAP_BUFFERS,
        &mut [pod(&formats)?],
    )?;

    // Offer frames at the rate of the camera on Windows.
    let every = Duration::from_secs(1) / FRAMES_PER_SECOND;
    // Request the latest link information before scheduling each frame.
    // Never modify a buffer after queue_raw_buffer, even to blank it.
    let pending = Rc::new(Cell::new(None));
    let barrier = core
        .add_listener_local()
        .done({
            let (pending, stream, node) = (pending.clone(), stream.clone(), node.clone());
            move |id, seq| {
                let Some((awaited, generation)) = pending.get() else {
                    return;
                };
                if id != PW_ID_CORE || seq != awaited {
                    return;
                }
                pending.set(None);
                if matches!(stream.state(), StreamState::Streaming) {
                    node.permitted.set(Some(generation));
                    if let Err(error) = stream.trigger_process() {
                        node.permitted.set(None);
                        node.shared
                            .lock()
                            .fail(format!("PipeWire trigger: {error}"));
                        let _ = stream.disconnect();
                    }
                }
            }
        })
        .register();
    let timer = main.0.loop_().add_timer({
        let (core, stream, node) = (core.clone(), stream.clone(), node.clone());
        move |_| {
            let generation = node.shared.lock().revoked;
            if let Err(error) = node.withdraw(&stream, generation) {
                node.shared.lock().fail(format!("PipeWire flush: {error}"));
                let _ = stream.disconnect();
                return;
            }
            if matches!(stream.state(), StreamState::Streaming) && pending.get().is_none() {
                match core.sync(0) {
                    Ok(seq) => pending.set(Some((seq, generation))),
                    Err(error) => node.shared.lock().fail(format!("PipeWire sync: {error}")),
                }
            }
        }
    });
    timer
        .update_timer(Some(every), Some(every))
        .into_sync_result()?;

    // connect() is asynchronous. Do not announce recovery while the node
    // has no usable id, or is still missing from this core's registry.
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        {
            let state = shared.lock();
            if let Some(error) = &state.error {
                return Err(error.clone().into());
            }
            if state.node.is_some_and(|id| {
                graph
                    .borrow()
                    .nodes
                    .get(&id)
                    .is_some_and(|(n, _)| n == name)
            }) {
                break;
            }
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || !running.get() {
            return Err("PipeWire did not publish the camera".into());
        }
        let result = main.iterate(Timeout::Finite(left));
        if result < 0 && result != -libc::EINTR {
            return Err(std::io::Error::from_raw_os_error(-result).into());
        }
    }
    let _ = ready.send(Ok(()));
    while running.get() {
        let result = main.iterate(Timeout::Infinite);
        if result < 0 && result != -libc::EINTR {
            let error = std::io::Error::from_raw_os_error(-result);
            shared
                .lock()
                .fail(format!("The PipeWire camera's loop failed: {error}"));
            break;
        }
    }

    // Still entered: nothing calls back on another thread while this ends.
    drop(timer);
    drop(barrier);
    // The node's own end is no failure.
    drop(stream_events);
    let _ = stream.disconnect();
    drop(stream);
    links.borrow_mut().clear();
    drop(registry_events);
    drop(registry);
    // PipeWire removed the node before another one may take its name.
    let removed = roundtrip(&main, &core);
    drop(core_events);
    drop(quit);
    drop(core);
    drop(main);
    removed
}

/// Returns once PipeWire did everything asked before, or it is gone.
fn roundtrip(main: &Entered, core: &CoreRc) -> Result<(), Error> {
    let pending = core.sync(0)?;
    let done = Rc::new(Cell::new(false));
    let _events = core
        .add_listener_local()
        .done({
            let done = done.clone();
            move |id, seq| {
                if id == PW_ID_CORE && seq == pending {
                    done.set(true);
                }
            }
        })
        .register();
    let until = Instant::now() + GONE_WITHIN;
    while !done.get() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("PipeWire did not confirm the camera registry".into());
        }
        let result = main.iterate(Timeout::Finite(left));
        if result < 0 && result != -libc::EINTR {
            return Err(std::io::Error::from_raw_os_error(-result).into());
        }
    }
    Ok(())
}

/// Every size of [`SIZES`] and nothing else, in NV12 at a steady rate, with
/// the colours of the pictures: BT.709 in 16 to 235.
pub(super) fn offer() -> Result<Vec<u8>, Error> {
    let [best, middle, least] = SIZES.map(|size| Rectangle {
        width: size.width,
        height: size.height,
    });
    let id = |id| Value::Id(Id(id));
    encode(pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        pod::property!(Key::MediaType, Id, MediaType::Video),
        pod::property!(Key::MediaSubtype, Id, MediaSubtype::Raw),
        pod::property!(Key::VideoFormat, Id, VideoFormat::NV12),
        pod::property!(
            Key::VideoSize,
            Choice,
            Enum,
            Rectangle,
            best,
            best,
            middle,
            least
        ),
        pod::property!(
            Key::VideoFramerate,
            Fraction,
            Fraction {
                num: FRAMES_PER_SECOND,
                denom: 1,
            }
        ),
        pod::property!(Key::VideoColorRange, id(sys::SPA_VIDEO_COLOR_RANGE_16_235)),
        pod::property!(Key::VideoColorMatrix, id(sys::SPA_VIDEO_COLOR_MATRIX_BT709)),
        pod::property!(
            Key::VideoTransferFunction,
            id(sys::SPA_VIDEO_TRANSFER_BT709)
        ),
        pod::property!(
            Key::VideoColorPrimaries,
            id(sys::SPA_VIDEO_COLOR_PRIMARIES_BT709)
        ),
    ))
}

/// Which of [`SIZES`] a negotiated format is, if it is one of them in NV12.
pub(super) fn chosen(format: &Pod) -> Option<usize> {
    let mut info = VideoInfoRaw::new();
    info.parse(format).ok()?;
    if info.format() != VideoFormat::NV12 {
        return None;
    }
    let Rectangle { width, height } = info.size();
    SIZES
        .iter()
        .position(|size| (size.width, size.height) == (width, height))
}

/// One block per buffer, both planes in it, rows without padding.
pub(super) fn buffers(size: Size) -> Result<Vec<u8>, Error> {
    let int = |choice| Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), choice)));
    let memory = (1 << sys::SPA_DATA_MemFd) | (1 << sys::SPA_DATA_MemPtr);
    encode(Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![
            Property::new(
                sys::SPA_PARAM_BUFFERS_buffers,
                int(ChoiceEnum::Range {
                    default: 4,
                    min: 2,
                    max: 8,
                }),
            ),
            Property::new(sys::SPA_PARAM_BUFFERS_blocks, Value::Int(1)),
            Property::new(sys::SPA_PARAM_BUFFERS_size, Value::Int(size.bytes() as i32)),
            Property::new(sys::SPA_PARAM_BUFFERS_stride, Value::Int(size.width as i32)),
            Property::new(
                sys::SPA_PARAM_BUFFERS_dataType,
                int(ChoiceEnum::Flags {
                    default: memory,
                    flags: vec![],
                }),
            ),
        ],
    })
}

/// Every buffer says when it was sent.
pub(super) fn header() -> Result<Vec<u8>, Error> {
    encode(Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(
                sys::SPA_PARAM_META_type,
                Value::Id(Id(sys::SPA_META_Header)),
            ),
            Property::new(
                sys::SPA_PARAM_META_size,
                Value::Int(std::mem::size_of::<sys::spa_meta_header>() as i32),
            ),
        ],
    })
}

pub(super) fn encode(object: Object) -> Result<Vec<u8>, Error> {
    Ok(
        PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(object))
            .map_err(|e| format!("Invalid PipeWire camera parameters: {e:?}"))?
            .0
            .into_inner(),
    )
}

pub(super) fn pod(bytes: &[u8]) -> Result<&Pod, Error> {
    Pod::from_bytes(bytes).ok_or_else(|| "Invalid PipeWire camera parameters".into())
}

/// A buffer dequeued from the stream. It goes back exactly once, when this
/// ends.
struct Lent<'s> {
    stream: &'s Stream,
    buffer: NonNull<pw::sys::pw_buffer>,
}

impl<'s> Lent<'s> {
    fn take(stream: &'s Stream) -> Option<Self> {
        // SAFETY: on the stream's thread. Drop queues it again.
        let buffer = unsafe { stream.dequeue_raw_buffer() };
        NonNull::new(buffer).map(|buffer| Self { stream, buffer })
    }
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        // SAFETY: dequeued from this stream by take, and queued only here.
        unsafe { self.stream.queue_raw_buffer(self.buffer.as_ptr()) };
    }
}

/// Hands the viewers the newest picture, or black.
fn fill(stream: &Stream, node: &Node) {
    // Hold the mutex until the buffer is handed back. A revoked grant
    // cannot queue any more live pixels.
    let shared = node.shared.lock();
    let permitted = node.permitted.take() == Some(shared.revoked);
    let Some(lent) = Lent::take(stream) else {
        return;
    };
    if permitted && shared.picture.is_some() {
        node.queued_for.set(Some(shared.revoked));
    }
    let sent = node.sent.get().wrapping_add(1);
    node.sent.set(sent);
    // SAFETY: dequeued, so only this thread uses it until Lent queues it.
    let live = unsafe { write(lent.buffer.as_ptr(), &shared, sent, permitted) };
    drop(lent);
    // Count only a fresh picture handed to the graph. A prepared picture
    // can be superseded or revoked without ever reaching a buffer.
    if let Some((at, size)) = live {
        crate::camera::note_delivery(at, size);
    }
    drop(shared);
}

/// The first plane of a buffer, if it has one.
///
/// # Safety
/// `buffer` is a live buffer of the stream, and nothing else uses it now.
unsafe fn plane<'b>(buffer: *mut pw::sys::pw_buffer) -> Option<&'b mut sys::spa_data> {
    let buffer = unsafe { buffer.as_ref()?.buffer.as_ref()? };
    if buffer.n_datas == 0 {
        return None;
    }
    unsafe { buffer.datas.as_mut() }
}

/// # Safety
/// As [`plane`], and the buffer's memory is mapped.
unsafe fn write(
    buffer: *mut pw::sys::pw_buffer,
    shared: &Shared,
    sent: u64,
    permitted: bool,
) -> Option<PictureStamp> {
    let data = unsafe { plane(buffer) }?;
    let mut live = None;
    let written = if data.data.is_null() {
        None
    } else {
        let to = unsafe {
            std::slice::from_raw_parts_mut(data.data.cast::<u8>(), data.maxsize as usize)
        };
        if permitted {
            frame(shared, to).map(|(size, stamp)| {
                live = stamp;
                size
            })
        } else {
            shared
                .size
                .map(|i| SIZES[i])
                .filter(|size| to.len() >= size.bytes())
                .inspect(|size| black(&mut to[..size.bytes()], *size))
        }
    };
    // An empty chunk, never what the buffer held before.
    let chunk = unsafe { data.chunk.as_mut() }?;
    chunk.offset = 0;
    chunk.size = written.map_or(0, |size| size.bytes() as u32);
    chunk.stride = written.map_or(0, |size| size.width as i32);
    let spa = unsafe { (*buffer).buffer };
    let size = std::mem::size_of::<sys::spa_meta_header>();
    let header = unsafe { sys::spa_buffer_find_meta_data(spa, sys::SPA_META_Header, size) };
    if let Some(header) = unsafe { header.cast::<sys::spa_meta_header>().as_mut() } {
        header.flags = 0;
        header.offset = 0;
        header.pts = monotonic();
        header.dts_offset = 0;
        header.seq = sent;
    }
    live
}

/// PipeWire's clock, in nanoseconds.
fn monotonic() -> i64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: writes only `now`. Linux always has CLOCK_MONOTONIC.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    #[cfg(target_pointer_width = "64")]
    let (seconds, nanos) = (now.tv_sec, now.tv_nsec);
    #[cfg(target_pointer_width = "32")]
    let (seconds, nanos) = (i64::from(now.tv_sec), i64::from(now.tv_nsec));
    seconds * 1_000_000_000 + nanos
}

/// Writes the picture for the viewers' size into `to`, or black when there is
/// none, it is old, or it is of another size. The size written, if any.
/// Only a live picture carries its timestamp and size index.
pub(super) fn frame(shared: &Shared, to: &mut [u8]) -> Option<(Size, Option<PictureStamp>)> {
    let index = shared.size?;
    let size = SIZES[index];
    let to = to.get_mut(..size.bytes())?;
    let picture = shared.picture.as_ref();
    let live = picture.filter(|picture| picture.size == index && picture.at.elapsed() < STALE);
    match live {
        Some(picture) => to.copy_from_slice(&picture.pixels),
        None => black(to, size),
    }
    Some((size, live.map(|pic| (pic.at, index))))
}

pub(super) fn black(to: &mut [u8], size: Size) {
    let (luma, colour) = to.split_at_mut(size.width as usize * size.height as usize);
    luma.fill(16);
    colour.fill(128);
}
