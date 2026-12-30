//! Read the *granted* PipeWire node directly. A cursor-only buffer may
//! have no video data. GStreamer's pipewiresrc can discard those buffers
//! as well as the bitmap, leaving an arrow baked into every pen stroke.
mod cursor;
use super::{copy_rows, Error, Picture, Size};
use crate::pipewire_loop::Entered;
use crate::supervisor::Publisher;
use cursor::Cursor;
pub(super) use cursor::Sprite;
use pipewire as pw;
use pw::{
    context::ContextRc,
    loop_::Timeout,
    properties::properties,
    spa::{
        param::{
            format::{FormatProperties as Key, MediaSubtype, MediaType},
            video::{VideoFormat, VideoInfoRaw},
            ParamType,
        },
        pod::{self, serialize::PodSerializer, Object, Pod, Property, Value},
        sys,
        utils::{Direction, Fraction, Id, Rectangle, SpaTypes},
    },
    stream::{Stream, StreamFlags, StreamListener, StreamRc, StreamState},
};
use std::{
    cell::RefCell,
    os::fd::OwnedFd,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

fn encode(object: Object) -> Result<Vec<u8>, Error> {
    Ok(
        PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(object))
            .map_err(|e| format!("Invalid PipeWire video parameters: {e:?}"))?
            .0
            .into_inner(),
    )
}

fn pod(bytes: &[u8]) -> Result<&Pod, Error> {
    Pod::from_bytes(bytes).ok_or_else(|| "Invalid PipeWire parameters".into())
}

fn offer(size: Option<Size>, max_fps: Option<u32>) -> Result<Vec<u8>, Error> {
    // Non-modifier formats request CPU-readable frames. Don't fixate
    // framerate: Mutter may offer a variable rate with a separate maximum.
    let mut format = pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        pod::property!(Key::MediaType, Id, MediaType::Video),
        pod::property!(Key::MediaSubtype, Id, MediaSubtype::Raw),
        pod::property!(
            Key::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA
        ),
    );
    if let Some(s) = size {
        format.properties.push(Property::new(
            Key::VideoSize.as_raw(),
            Value::Rectangle(Rectangle {
                width: s.width.into(),
                height: s.height.into(),
            }),
        ));
        // Mutter creates its virtual monitor at the negotiated maximum.
        // Keep the actual rate variable so idle frames need not be sent.
        if let Some(fps) = max_fps {
            format.properties.push(Property::new(
                Key::VideoMaxFramerate.as_raw(),
                Value::Fraction(Fraction {
                    num: fps.clamp(1, 120),
                    denom: 1,
                }),
            ));
        }
    }
    encode(format)
}

fn cursor_param() -> Result<Vec<u8>, Error> {
    use pw::spa::utils::{Choice, ChoiceEnum, ChoiceFlags};
    // A fixed large bitmap size silently excludes metadata from
    // compositors with smaller cursor limits. Negotiate the intersection.
    let sizes = Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Range {
            default: cursor::meta_size(64) as i32,
            min: cursor::meta_size(1) as i32,
            max: cursor::META_SIZE as i32,
        },
    );
    encode(Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(
                sys::SPA_PARAM_META_type,
                Value::Id(Id(sys::SPA_META_Cursor)),
            ),
            Property::new(
                sys::SPA_PARAM_META_size,
                Value::Choice(pod::ChoiceValue::Int(sizes)),
            ),
        ],
    })
}

#[derive(Default)]
struct State {
    format: VideoInfoRaw,
    size: Option<(u32, u32)>,
    rejected_turn: Option<(u32, u32)>,
    next: Option<Picture>,
    cursor: Cursor,
    error: Option<String>,
}

impl State {
    fn negotiate(&mut self, stream: &Stream, param: &Pod, metadata: bool) -> Result<(), Error> {
        self.format
            .parse(param)
            .map_err(|_| "Invalid PipeWire video format")?;
        if metadata {
            let meta = cursor_param()?;
            stream.update_params(&mut [pod(&meta)?])?;
        }
        Ok(())
    }

    fn receive(&mut self, stream: &Stream) -> Result<(), Error> {
        // SAFETY: this non-RT listener runs on the capture thread only.
        // PipeWire owns both the mapped buffer and its metadata until it
        // is returned. Nothing borrowed from it escapes read_buffer.
        unsafe {
            let raw = stream.dequeue_raw_buffer();
            if let Some(b) = raw.as_ref() {
                let result = self.read_buffer(b.buffer);
                stream.queue_raw_buffer(raw);
                result?;
            }
        }
        Ok(())
    }

    /// The caller holds a dequeued PipeWire buffer with MAP_BUFFERS.
    unsafe fn read_buffer(&mut self, buffer: *mut sys::spa_buffer) -> Result<(), Error> {
        let Some(buf) = (unsafe { buffer.as_ref() }) else {
            return Ok(());
        };
        // The safe find_meta accessor doesn't expose the allocation
        // length. Bound both variable offsets by the actual metadata size.
        if let Some(meta) =
            unsafe { sys::spa_buffer_find_meta(buffer, sys::SPA_META_Cursor).as_ref() }
        {
            if !meta.data.is_null() && meta.size as usize <= cursor::META_SIZE {
                let bytes =
                    unsafe { std::slice::from_raw_parts(meta.data.cast(), meta.size as usize) };
                self.cursor.read(bytes);
            }
        }
        if buf.n_datas == 0 {
            return Ok(());
        }
        let d = unsafe { buf.datas.as_ref() }.ok_or("Missing PipeWire video plane")?;
        let Some(chunk) = (unsafe { d.chunk.as_ref() }) else {
            return Ok(());
        };
        if chunk.size == 0
            || chunk.flags
                & (sys::SPA_CHUNK_FLAG_CORRUPTED as i32 | sys::SPA_CHUNK_FLAG_EMPTY as i32)
                != 0
        {
            return Ok(());
        }
        if d.data.is_null() || d.maxsize == 0 {
            return Err("PipeWire did not map desktop pixels".into());
        }
        let offset = chunk.offset % d.maxsize;
        if chunk.size > d.maxsize - offset {
            return Err("Truncated PipeWire desktop pixels".into());
        }
        let bytes = unsafe {
            std::slice::from_raw_parts(
                d.data.cast::<u8>().add(offset as usize),
                chunk.size as usize,
            )
        };
        let Rectangle { width, height } = self.format.size();
        // The old pool can still deliver a few frames after KScreen
        // restores the working mode. Do not publish that rejected size.
        if self.rejected_turn == Some((width, height)) {
            return Ok(());
        }
        self.rejected_turn = None;
        let mut pixels = copy_rows(bytes, chunk.stride, width, height)?;
        let used = width as usize * height as usize * 4;
        color(self.format.format(), &mut pixels[..used])?;
        self.size = Some((width, height));
        self.next = Some((width, height, Arc::new(pixels)));
        Ok(())
    }
}

fn color(format: VideoFormat, pixels: &mut [u8]) -> Result<(), Error> {
    match format {
        VideoFormat::BGRA | VideoFormat::BGRx => {}
        VideoFormat::RGBA | VideoFormat::RGBx => {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        _ => return Err("Unknown PipeWire pixel format".into()),
    }
    Ok(())
}

// Check the actual pixels, including the alpha byte of opaque black. A
// stride or FFmpeg padding byte must not make an untouched buffer valid.
fn turned_picture((w, h, pixels): &Picture, wanted: Size) -> bool {
    (*w, *h) == (u32::from(wanted.width), u32::from(wanted.height))
        && pixels[..*w as usize * *h as usize * 4]
            .iter()
            .any(|&b| b != 0)
}

/// Mutter 46 can negotiate a mode, then send nothing but cursor
/// metadata on a static screen. Pausing and resuming the same stream
/// asks it to repaint the view, without closing the portal or changing
/// any monitor. Try once per missing picture, within the existing wait.
#[derive(Default)]
enum Redraw {
    #[default]
    Idle,
    Waiting(Instant),
    Pausing(Instant),
    Requested,
}

impl Redraw {
    fn active(&mut self, now: Instant, streaming: bool, missing: bool) -> Option<bool> {
        match self {
            // Always resume our own pause, even if the picture arrived in
            // the meantime. A Paused signal can arrive within 2 ms. Give
            // Mutter a frame interval after the last cursor-only update
            // or its rate limit can discard the repaint on resume.
            Self::Pausing(at) => {
                if now.duration_since(*at) >= Duration::from_millis(100) {
                    *self = Self::Requested;
                    return Some(true);
                }
            }
            _ if !missing => *self = Self::Idle,
            Self::Idle if streaming => *self = Self::Waiting(now),
            Self::Waiting(at) if streaming && now.duration_since(*at) >= Duration::from_secs(1) => {
                *self = Self::Pausing(now);
                return Some(false);
            }
            _ => {}
        }
        None
    }
}

pub(super) struct Reader {
    // Drop the listener before its stream and the stream before its loop.
    _listener: StreamListener<Rc<RefCell<State>>>,
    stream: StreamRc,
    main: Entered,
    redraw: Option<RefCell<Redraw>>,
    state: Rc<RefCell<State>>,
}

impl Reader {
    pub fn new(
        remote: OwnedFd,
        node: u32,
        metadata: bool,
        size: Option<Size>,
        fps: u32,
    ) -> Result<Self, Error> {
        let main = Entered::new()?;
        let core = ContextRc::new(&main.0, None)?.connect_fd_rc(remote, None)?;
        let state = Rc::new(RefCell::new(State::default()));
        let stream = StreamRc::new(
            core,
            "EternalMonitor",
            properties! {
                *pw::keys::MEDIA_TYPE => "Video",
                *pw::keys::MEDIA_CATEGORY => "Capture",
                *pw::keys::MEDIA_ROLE => "Screen",
            },
        )?;
        let listener = stream
            .add_local_listener_with_user_data(state.clone())
            .param_changed(move |stream, state, id, param| {
                if id == ParamType::Format.as_raw() {
                    if let Some(param) = param {
                        let mut state = state.borrow_mut();
                        if let Err(e) = state.negotiate(stream, param, metadata) {
                            state.error = Some(e.to_string());
                        }
                    }
                }
            })
            .process(|stream, state| {
                let mut state = state.borrow_mut();
                if let Err(e) = state.receive(stream) {
                    state.error = Some(e.to_string());
                }
            })
            .register()?;
        let params = offer(size, super::gnome().then_some(fps))?;
        stream.connect(
            Direction::Input,
            Some(node),
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
            &mut [pod(&params)?],
        )?;
        Ok(Self {
            _listener: listener,
            stream,
            main,
            redraw: (size.is_some() && super::gnome()).then(RefCell::default),
            state,
        })
    }

    pub fn check(&self) -> Result<(), Error> {
        if let Some(error) = self.state.borrow_mut().error.take() {
            return Err(error.into());
        }
        match self.stream.state() {
            StreamState::Error(e) => Err(format!("PipeWire: {e}").into()),
            StreamState::Unconnected => Err("PipeWire screen sharing ended".into()),
            _ => Ok(()),
        }
    }

    pub fn size(&self) -> Result<Option<(u32, u32)>, Error> {
        self.iterate(Duration::ZERO)?;
        Ok(self.state.borrow().size)
    }

    /// Used only on a fixed-mode KWin output after changing its orientation.
    /// Keep a valid first frame queued. Never publish the empty transition
    /// frames, or report the new geometry to the input relay before it works.
    pub fn verify_turn(&self, wanted: Size, current: impl Fn() -> bool) -> Result<bool, Error> {
        self.state.borrow_mut().rejected_turn = None;
        let until = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            if !current() {
                return Err("Viewer left during rotation".into());
            }
            self.iterate(Duration::from_millis(20))?;
            let mut state = self.state.borrow_mut();
            if state
                .next
                .as_ref()
                .is_some_and(|picture| turned_picture(picture, wanted))
            {
                return Ok(true);
            }
            state.next = None;
            if std::time::Instant::now() >= until {
                state.rejected_turn = Some((u32::from(wanted.width), u32::from(wanted.height)));
                state.size = None;
                return Ok(false);
            }
        }
    }

    pub(super) fn iterate(&self, timeout: Duration) -> Result<(), Error> {
        let result = self.main.iterate(Timeout::Finite(timeout));
        if result < 0 && result != -libc::EINTR {
            return Err(std::io::Error::from_raw_os_error(-result).into());
        }
        self.check()?;
        if let Some(redraw) = &self.redraw {
            let missing = {
                let state = self.state.borrow();
                let Rectangle { width, height } = state.format.size();
                width != 0 && height != 0 && state.size != Some((width, height))
            };
            let running = matches!(self.stream.state(), StreamState::Streaming);
            let action = redraw.borrow_mut().active(Instant::now(), running, missing);
            if let Some(active) = action {
                tracing::debug!(active, "Requesting a GNOME desktop redraw");
                self.stream.set_active(active)?;
            }
        }
        Ok(())
    }

    pub fn settle_pointer(&self, current: impl Fn() -> bool) -> Result<(), Error> {
        // The first update can precede the addition of the new EIS touch
        // device. Mutter hides the cursor on hotplug, even if the first
        // motion has already reached its destination. Let the setup events
        // drain for the full initial window. Never delay an active session.
        let until = Instant::now() + Duration::from_millis(120);
        loop {
            if !current() {
                return Err("Viewer left during input setup".into());
            }
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            self.iterate(left.min(Duration::from_millis(20)))?;
        }
        Ok(())
    }

    pub fn next(&self) -> Result<Option<Picture>, Error> {
        if self.state.borrow().next.is_none() {
            self.iterate(Duration::from_millis(20))?;
        }
        Ok(self.state.borrow_mut().next.take())
    }

    pub fn hotspot(&self) -> Option<(i32, i32)> {
        let state = self.state.borrow();
        state.cursor.hotspot(state.size?)
    }

    pub fn pointer(&self, publisher: Publisher, marking: bool) -> Option<Sprite> {
        let mut state = self.state.borrow_mut();
        let size = state.size?;
        state.cursor.publish(publisher, size, marking)
    }

    /// Maximum frames per second in the stream format, if advertised.
    /// The compositor can still drive the actual monitor at a lower rate.
    pub fn rate(&self) -> Option<u32> {
        let max = self.state.borrow().format.max_framerate();
        (max.num > 0 && max.denom > 0)
            .then(|| (f64::from(max.num) / f64::from(max.denom)).round() as u32)
    }

    pub fn resize(&self, size: Size, fps: u32) -> Result<(), Error> {
        let params = offer(Some(size), super::gnome().then_some(fps))?;
        self.stream.update_params(&mut [pod(&params)?])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_negotiated_mode_missing_its_first_picture_requests_a_redraw() {
        let mut redraw = Redraw::default();
        let now = Instant::now();
        let later = now + Duration::from_secs(2);
        assert_eq!(redraw.active(now, true, false), None);
        assert_eq!(redraw.active(now, false, true), None);
        assert_eq!(redraw.active(later, true, true), None);
        let pause = later + Duration::from_secs(1);
        assert_eq!(redraw.active(pause, true, true), Some(false));
        assert_eq!(redraw.active(pause, true, true), None);
        // Pixels that arrive while pausing must not strand the stream.
        assert_eq!(redraw.active(pause, false, false), None);
        assert_eq!(
            redraw.active(pause + Duration::from_millis(100), false, false),
            Some(true)
        );
        let next = pause + Duration::from_secs(4);
        assert_eq!(redraw.active(next, true, true), None);
        assert_eq!(redraw.active(next, true, false), None);
        assert_eq!(redraw.active(next, true, true), None);
        let again = next + Duration::from_secs(1);
        assert_eq!(redraw.active(again, true, true), Some(false));
        let deadline = again + Duration::from_millis(100);
        assert_eq!(redraw.active(deadline, true, true), Some(true));
        assert_eq!(
            redraw.active(deadline + Duration::from_secs(3), true, true),
            None
        );
    }

    #[test]
    fn a_rotated_frame_needs_pixels_in_the_new_orientation() {
        let size = Size {
            width: 2,
            height: 4,
        };
        let mut data = vec![0; 32 + 64];
        data[32] = 255;
        assert!(!turned_picture(&(2, 4, Arc::new(data.clone())), size));
        // Opaque black is a real picture, even with no colour information.
        for a in data[..32].iter_mut().skip(3).step_by(4) {
            *a = 255;
        }
        assert!(!turned_picture(&(4, 2, Arc::new(data.clone())), size));
        assert!(turned_picture(&(2, 4, Arc::new(data)), size));
    }

    #[test]
    fn only_virtual_nodes_request_a_size_and_neither_requires_fixed_fps() {
        for size in [None, Some("960x540".parse().unwrap())] {
            for max in [None, Some(30), Some(60), Some(90), Some(120)] {
                let bytes = offer(size, max).unwrap();
                let pod = pod(&bytes).unwrap().as_object().unwrap();
                let prop = |k: Key| pod.find_prop(Id(k.as_raw()));
                assert!(prop(Key::VideoFramerate).is_none());
                assert_eq!(prop(Key::VideoSize).is_some(), size.is_some());
                let rate = prop(Key::VideoMaxFramerate).map(|p| {
                    let fraction = p.value().get_fraction().unwrap();
                    (fraction.num, fraction.denom)
                });
                assert_eq!(rate, size.and(max).map(|hz| (hz, 1)));
            }
        }
        assert!(pod(&cursor_param().unwrap()).is_ok());
    }
}
