use super::source::{buffers, chosen, encode, frame, header, offer, pod, Picture, Shared, Source};
use super::*;
use crate::pipewire_loop::tests::nodes;
use eternal_wire::camera::feed::{Size, STALE_AFTER_MS};
use pipewire as pw;
use pw::{
    context::ContextRc,
    link::{Link, LinkListener, LinkState},
    loop_::Timeout,
    main_loop::MainLoopRc,
    properties::properties,
    spa::{
        buffer::meta::MetaHeader,
        param::{
            format::{FormatProperties as Key, MediaSubtype, MediaType},
            video::{VideoFormat, VideoInfoRaw},
            ParamType,
        },
        pod::{self, deserialize::PodDeserializer, ChoiceValue, Object, Value},
        sys,
        utils::{Choice, ChoiceEnum, Direction, Fraction, Rectangle, SpaTypes},
    },
    stream::{StreamFlags, StreamRc, StreamState},
    types::ObjectType,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread::JoinHandle,
    time::Duration,
};

#[test]
fn scheduling_follows_the_server_even_if_the_client_is_newer() {
    for version in ["0.3.85", "1.0.5", "1.2.7", "", "1", "invalid"] {
        assert_eq!(
            source::scheduling(version),
            StreamFlags::TRIGGER,
            "{version}"
        );
    }
    for version in ["1.4.0", "1.4.2-1", "1.6.0", "1.10.1", "2.0.0"] {
        assert_eq!(
            source::scheduling(version),
            StreamFlags::DRIVER,
            "{version}"
        );
    }
}

fn viewer(id: &str) -> Program {
    Program {
        id: id.into(),
        name: None,
        file: None,
    }
}

fn is_black(pixels: &[u8], size: Size) -> bool {
    // Check every byte in blocks. A byte-at-a-time loop in a debug build
    // can take longer than the next frame on an emulated desktop.
    fn solid(plane: &[u8], value: u8) -> bool {
        let block = [value; 4096];
        plane
            .chunks(block.len())
            .all(|chunk| chunk == &block[..chunk.len()])
    }
    let luma = size.width as usize * size.height as usize;
    pixels.len() == size.bytes() && solid(&pixels[..luma], 16) && solid(&pixels[luma..], 128)
}

/// A picture that only fits its own size: 8 by 8 squares, a mark in the last
/// dot of every row and colour that differs between U and V.
fn pattern(size: Size, seed: u8) -> Vec<u8> {
    let (width, height) = (size.width as usize, size.height as usize);
    let mut pixels = vec![0; size.bytes()];
    let (luma, colour) = pixels.split_at_mut(width * height);
    // Prepare the repeating rows once. Generating a 1080p pattern must
    // leave time to check every black frame arriving in the meantime.
    let rows = [(32, 220), (220, 32)].map(|(a, b)| {
        let mut row = [[a; 8], [b; 8]].concat().repeat(width.div_ceil(16));
        row[width - 1] = 128;
        row
    });
    for (y, line) in luma.chunks_exact_mut(width).enumerate() {
        line.copy_from_slice(&rows[(y / 8 + usize::from(seed)) % 2][..width]);
    }
    let uv = [60 + seed, 200 - seed].repeat(width / 2);
    for line in colour.chunks_exact_mut(width) {
        line.copy_from_slice(&uv);
    }
    pixels
}

fn decode(bytes: &[u8]) -> Object {
    match PodDeserializer::deserialize_any_from(bytes).unwrap().1 {
        Value::Object(object) => object,
        other => panic!("not an object: {other:?}"),
    }
}

fn value(object: &Object, key: u32) -> &Value {
    &object
        .properties
        .iter()
        .find(|p| p.key == key)
        .unwrap()
        .value
}

#[test]
fn permission_follows_a_reader_and_never_a_reused_node_number() {
    let mut g = Graph::default();
    g.node(8, "source", "88", None);
    g.node(9, "reader", "99", None);
    g.link(17, 8, 9);
    assert_eq!(g.consumers(8), vec![viewer("pw-0-99")]);
    g.remove(9);
    assert!(g.consumers(8).is_empty());
    g.node(9, "reader", "101", None);
    assert_eq!(g.consumers(8), vec![viewer("pw-0-101")]);
    g.remove(17);
    assert!(g.consumers(8).is_empty());
}

#[test]
fn only_links_from_the_camera_count_and_each_reader_once() {
    let mut g = Graph::default();
    g.node(1, "source", "10", None);
    g.node(2, "source", "20", None); // Same name, different node.
    g.node(3, "reader", "30", None);
    g.node(4, "reader", "40", None);
    g.link(5, 2, 3);
    assert!(g.consumers(1).is_empty());
    g.link(6, 1, 4);
    g.link(7, 1, 3);
    g.link(8, 1, 3);
    assert_eq!(g.consumers(1), vec![viewer("pw-0-30"), viewer("pw-0-40")]);
}

#[test]
fn the_question_uses_only_the_apps_display_name_and_approval_stays_with_its_reader() {
    let mut graph = Graph::default();
    graph.link(10, 1, 2);
    graph.link(11, 1, 3);
    for reader in [2, 3] {
        graph.node(
            reader,
            "A private call title",
            &reader.to_string(),
            Some("  My\u{202e}\n“Video”  "),
        );
    }
    let programs = graph.consumers(1);
    assert_eq!(programs.len(), 2);
    assert_ne!(programs[0].id, programs[1].id);
    for program in programs {
        assert_eq!(program.name.as_deref(), Some("My 'Video'"));
        assert_eq!(program.file, None);
    }
    graph.remove(11);
    for name in [
        None,
        Some("\u{200b}"),
        Some("/private/call"),
        Some(r"C:\call"),
    ] {
        graph.node(2, "A private call title", "2", name);
        assert_eq!(graph.consumers(1), vec![viewer("pw-0-2")]);
    }
}

#[test]
fn approval_never_crosses_connections_even_if_the_daemon_reuses_every_id() {
    let viewers = || {
        let mut graph = Graph::connected();
        graph.node(1, "source", "10", None);
        graph.node(2, "reader", "11", None);
        graph.link(3, 1, 2);
        graph.consumers(1)
    };
    let before = viewers();
    let after = viewers();
    assert_eq!(before.len(), 1);
    assert_eq!(after.len(), 1);
    assert_ne!(before[0].id, after[0].id);
}

#[test]
fn an_unknown_link_blocks_the_known_reader_until_resolved_or_gone() {
    let mut graph = Graph::connected();
    graph.node(2, "reader", "11", None);
    graph.link(3, 1, 2);
    let approved = graph.consumers(1);
    assert_eq!(approved.len(), 1);
    graph.link(4, 1, 5);
    assert!(graph.consumers(1).is_empty());
    graph.node(5, "other", "", None);
    assert!(graph.consumers(1).is_empty());
    graph.node(5, "other", "12", None);
    assert_eq!(graph.consumers(1).len(), 2);
    graph.remove(5);
    assert!(graph.consumers(1).is_empty());
    graph.remove(4);
    assert_eq!(graph.consumers(1), approved);
    graph.link(6, u32::MAX, u32::MAX);
    assert!(graph.consumers(1).is_empty());
    graph.link(6, 7, 8);
    assert_eq!(graph.consumers(1), approved);
}

#[test]
fn the_offer_is_exactly_the_sizes_of_the_windows_camera() {
    let offer = decode(&offer().unwrap());
    assert_eq!(offer.type_, SpaTypes::ObjectParamFormat.as_raw());
    assert_eq!(offer.id, ParamType::EnumFormat.as_raw());
    assert_eq!(offer.properties.len(), 9);
    let id = |key: Key| match value(&offer, key.as_raw()) {
        Value::Id(id) => id.0,
        other => panic!("{other:?}"),
    };
    assert_eq!(id(Key::MediaType), MediaType::Video.as_raw());
    assert_eq!(id(Key::MediaSubtype), MediaSubtype::Raw.as_raw());
    assert_eq!(id(Key::VideoFormat), VideoFormat::NV12.as_raw());
    let Value::Choice(ChoiceValue::Rectangle(Choice(_, sizes))) =
        value(&offer, Key::VideoSize.as_raw())
    else {
        panic!("the sizes are no choice");
    };
    let ChoiceEnum::Enum {
        default,
        alternatives,
    } = sizes
    else {
        panic!("the sizes are no list");
    };
    let pair = |r: &Rectangle| Size {
        width: r.width,
        height: r.height,
    };
    assert_eq!(pair(default), SIZES[0]);
    assert_eq!(alternatives.iter().map(pair).collect::<Vec<_>>(), SIZES);
    let Value::Fraction(rate) = value(&offer, Key::VideoFramerate.as_raw()) else {
        panic!("no fixed rate");
    };
    assert_eq!((rate.num, rate.denom), (30, 1));
    // The colours of the pictures, as on Windows.
    assert_eq!(id(Key::VideoColorRange), sys::SPA_VIDEO_COLOR_RANGE_16_235);
    assert_eq!(id(Key::VideoColorMatrix), sys::SPA_VIDEO_COLOR_MATRIX_BT709);
    assert_eq!(
        id(Key::VideoTransferFunction),
        sys::SPA_VIDEO_TRANSFER_BT709
    );
    assert_eq!(
        id(Key::VideoColorPrimaries),
        sys::SPA_VIDEO_COLOR_PRIMARIES_BT709
    );
}

fn format(video: VideoFormat, width: u32, height: u32) -> Vec<u8> {
    encode(pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::Format,
        pod::property!(Key::MediaType, Id, MediaType::Video),
        pod::property!(Key::MediaSubtype, Id, MediaSubtype::Raw),
        pod::property!(Key::VideoFormat, Id, video),
        pod::property!(Key::VideoSize, Rectangle, Rectangle { width, height }),
        pod::property!(
            Key::VideoFramerate,
            Fraction,
            Fraction { num: 30, denom: 1 }
        ),
    ))
    .unwrap()
}

#[test]
fn only_an_offered_size_in_nv12_is_chosen() {
    for (index, size) in SIZES.into_iter().enumerate() {
        let bytes = format(VideoFormat::NV12, size.width, size.height);
        assert_eq!(chosen(pod(&bytes).unwrap()), Some(index));
        let bytes = format(VideoFormat::I420, size.width, size.height);
        assert_eq!(chosen(pod(&bytes).unwrap()), None);
        // Turned on its side is not offered either.
        let bytes = format(VideoFormat::NV12, size.height, size.width);
        assert_eq!(chosen(pod(&bytes).unwrap()), None);
    }
    for (width, height) in [(800, 600), (1920, 1088), (0, 0)] {
        let bytes = format(VideoFormat::NV12, width, height);
        assert_eq!(chosen(pod(&bytes).unwrap()), None);
    }
}

#[test]
fn a_buffer_holds_one_picture_without_padding() {
    for size in SIZES {
        let params = decode(&buffers(size).unwrap());
        assert_eq!(params.type_, SpaTypes::ObjectParamBuffers.as_raw());
        assert_eq!(params.id, ParamType::Buffers.as_raw());
        let int = |key| match value(&params, key) {
            Value::Int(int) => *int,
            other => panic!("{other:?}"),
        };
        assert_eq!(int(sys::SPA_PARAM_BUFFERS_blocks), 1);
        assert_eq!(int(sys::SPA_PARAM_BUFFERS_size) as usize, size.bytes());
        assert_eq!(int(sys::SPA_PARAM_BUFFERS_stride) as u32, size.width);
        assert!(matches!(
            value(&params, sys::SPA_PARAM_BUFFERS_buffers),
            Value::Choice(ChoiceValue::Int(Choice(
                _,
                ChoiceEnum::Range { min: 2, max: 8, .. }
            )))
        ));
    }
}

#[test]
fn every_buffer_can_say_when_it_was_sent() {
    let meta = decode(&header().unwrap());
    assert_eq!(meta.type_, SpaTypes::ObjectParamMeta.as_raw());
    assert_eq!(meta.id, ParamType::Meta.as_raw());
    assert!(matches!(
        value(&meta, sys::SPA_PARAM_META_type),
        Value::Id(id) if id.0 == sys::SPA_META_Header
    ));
    assert!(matches!(
        value(&meta, sys::SPA_PARAM_META_size),
        Value::Int(size) if *size as usize == std::mem::size_of::<sys::spa_meta_header>()
    ));
}

fn picture(size: usize) -> Picture {
    Picture {
        size,
        at: Instant::now(),
        pixels: pattern(SIZES[size], 9),
    }
}

#[test]
fn each_viewer_or_size_change_revokes_even_an_unfinished_draw() {
    let mut shared = Shared::default();
    shared.heard(vec![viewer("pw-1")]);
    shared.chose(Some(1));
    // Even with no picture a draw may be in flight.
    assert_eq!(shared.revoked, 2);
    shared.picture = Some(picture(1));
    shared.heard(vec![viewer("pw-1"), viewer("pw-2")]);
    assert!(shared.picture.is_none());
    assert_eq!(shared.revoked, 3);
    shared.revoke();
    assert_eq!(shared.revoked, 4);

    shared.picture = Some(picture(1));
    shared.fail("gone".into());
    assert!(shared.viewers.is_empty() && shared.size.is_none() && shared.picture.is_none());
    assert_eq!(shared.revoked, 5);
    // What PipeWire says after doesn't bring them back, and the first reason
    // stays.
    shared.heard(vec![viewer("pw-1")]);
    shared.chose(Some(1));
    shared.fail("later".into());
    assert!(shared.viewers.is_empty() && shared.size.is_none());
    assert_eq!(shared.error.as_deref(), Some("gone"));
}

#[test]
fn a_camera_whose_node_stopped_wants_nothing_at_once() {
    let mut camera = LinuxCamera::with(Source::detached());
    let shared = camera.source.shared.clone();
    shared.lock().heard(vec![viewer("pw-1")]);
    shared.lock().chose(Some(1));
    assert!(camera.wanted().is_some());
    camera.show(1, &mut |to| to.fill(200));
    assert!(shared.lock().picture.is_some());

    shared
        .lock()
        .fail("PipeWire disconnected the camera".into());
    // Before the service looks again.
    camera.show(1, &mut |_| panic!("drew for a node that stopped"));
    assert!(camera.wanted().is_none());
    // The node is made again a moment later.
    assert!(camera.retry_at.is_some_and(|at| at > Instant::now()));
}

#[test]
fn a_buffer_gets_the_fresh_picture_of_its_size_or_black() {
    let mut shared = Shared::default();
    let mut to = vec![7; SIZES[0].bytes() + 5];
    assert_eq!(frame(&shared, &mut to), None);
    shared.chose(Some(1));
    let size = SIZES[1];
    assert_eq!(frame(&shared, &mut to), Some((size, None)));
    assert!(is_black(&to[..size.bytes()], size));

    let pixels = pattern(size, 3);
    shared.picture = Some(Picture {
        size: 1,
        at: Instant::now(),
        pixels: pixels.clone(),
    });
    let at = shared.picture.as_ref().unwrap().at;
    assert_eq!(frame(&shared, &mut to), Some((size, Some((at, 1)))));
    assert_eq!(to[..size.bytes()], pixels);

    // Too old to show.
    let old = Duration::from_millis(STALE_AFTER_MS + 1);
    shared.picture.as_mut().unwrap().at = Instant::now().checked_sub(old).unwrap();
    assert_eq!(frame(&shared, &mut to), Some((size, None)));
    assert!(is_black(&to[..size.bytes()], size));

    // Drawn for another size.
    shared.picture = Some(Picture {
        size: 2,
        at: Instant::now(),
        pixels: pattern(SIZES[2], 1),
    });
    frame(&shared, &mut to);
    assert!(is_black(&to[..size.bytes()], size));

    // A buffer that can't hold it gets nothing.
    assert_eq!(frame(&shared, &mut vec![0; size.bytes() - 1]), None);

    // A new size leaves no picture behind.
    shared.picture = Some(Picture {
        size: 1,
        at: Instant::now(),
        pixels,
    });
    shared.chose(Some(0));
    assert!(shared.picture.is_none());
}

#[test]
fn draws_only_for_the_viewers_and_size_the_service_knows() {
    let mut camera = LinuxCamera::with(Source::detached());
    let shared = camera.source.shared.clone();
    let shown = |size: usize| {
        let shared = shared.lock();
        let picture = shared.picture.as_ref()?;
        assert_eq!(picture.size, size);
        assert_eq!(picture.pixels.len(), SIZES[size].bytes());
        Some(picture.pixels.clone())
    };
    assert!(camera.wanted().is_none());
    camera.show(1, &mut |_| panic!("nobody watches"));

    shared.lock().heard(vec![viewer("pw-1")]);
    // Not before the viewer chose a size.
    assert!(camera.wanted().is_none());
    camera.show(1, &mut |_| panic!("no size chosen"));

    shared.lock().chose(Some(1));
    let taken = camera.wanted().unwrap();
    assert_eq!((taken.size, taken.programs), (1, vec![viewer("pw-1")]));
    camera.show(0, &mut |_| panic!("drew another size"));
    camera.show(1, &mut |to| to[..10].fill(235));
    let pixels = shown(1).unwrap();
    // What draw left out is black.
    assert!(pixels[..10].iter().all(|&y| y == 235));
    let mut rest = pixels.clone();
    rest[..10].fill(16);
    assert!(is_black(&rest, SIZES[1]));

    // A second viewer: the picture goes at once, and nothing is drawn until
    // the service heard of it.
    shared.lock().heard(vec![viewer("pw-1"), viewer("pw-2")]);
    assert!(shown(1).is_none());
    camera.show(1, &mut |_| panic!("drew for a viewer nobody let in"));
    assert_eq!(camera.wanted().unwrap().programs.len(), 2);
    camera.show(1, &mut |to| to.fill(200));
    assert!(shown(1).is_some());

    // One that comes while a picture is drawn doesn't get it either.
    camera.show(1, &mut |to| {
        shared.lock().heard(vec![viewer("pw-2")]);
        to.fill(100);
    });
    assert!(shown(1).is_none());

    // No old picture survives a disconnect/relink during the draw, even
    // when both the list and format end up exactly as they started.
    camera.wanted().unwrap();
    camera.show(1, &mut |to| {
        let mut state = shared.lock();
        let viewers = state.viewers.clone();
        state.heard(Vec::new());
        state.heard(viewers);
        to.fill(100);
    });
    assert!(shown(1).is_none());
    camera.show(1, &mut |to| {
        shared.lock().chose(None);
        shared.lock().chose(Some(1));
        to.fill(100);
    });
    assert!(shown(1).is_none());

    // The viewers choose another size.
    assert_eq!(camera.wanted().unwrap().size, 1);
    shared.lock().chose(Some(2));
    camera.show(1, &mut |_| panic!("drew the old size"));
    assert_eq!(camera.wanted().unwrap().size, 2);
    camera.show(2, &mut |to| to.fill(90));
    assert!(shown(2).is_some());

    // Words and the still picture leave nothing behind.
    camera.say(2, "The camera is off");
    assert!(shown(2).is_none());
    camera.show(2, &mut |to| to.fill(90));
    camera.clear();
    assert!(shown(2).is_none());

    // The last viewer left.
    shared.lock().heard(vec![]);
    assert!(camera.wanted().is_none());
    camera.show(2, &mut |_| panic!("camera with no viewer"));
}

// What follows runs on a private PipeWire, as scripts/test-linux-media.sh
// starts it.

fn isolated() {
    assert_eq!(std::env::var("ETERNAL_TEST_AUDIO").as_deref(), Ok("null"));
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..250 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("{what}");
}

fn node(camera: &LinuxCamera) -> u32 {
    let mut node = None;
    until("The camera has no PipeWire node", || {
        node = camera.source.shared.lock().node;
        node.is_some()
    });
    node.unwrap()
}

#[derive(Debug)]
struct Seen {
    width: u32,
    height: u32,
    stride: i32,
    pixels: Vec<u8>,
    /// When the camera sent it.
    pts: Option<i64>,
}

impl Seen {
    /// Exactly a picture of this size, and either black or `picture`.
    fn check(&self, size: Size, picture: Option<&[u8]>) -> bool {
        assert_eq!(
            (
                self.width,
                self.height,
                self.stride as u32,
                self.pixels.len()
            ),
            (size.width, size.height, size.width, size.bytes()),
            "The picture has another geometry"
        );
        let black = is_black(&self.pixels, size);
        assert!(
            black || picture == Some(&self.pixels[..]),
            "The viewer saw a picture that wasn't meant for it"
        );
        !black
    }
}

/// What a viewer hears from PipeWire.
enum Heard {
    /// The format PipeWire settled on, with its colours.
    Format {
        size: Size,
        range: u32,
        matrix: u32,
    },
    /// Its link to the camera carries pictures.
    Active,
    /// Why its link or stream can't work.
    Failed(String),
    Picture(Seen),
}

/// A separate PipeWire client that reads the camera at exactly one size, as
/// a program would.
pub(in crate::camera) struct Viewer {
    size: Size,
    stop: Arc<AtomicBool>,
    heard: mpsc::Receiver<Heard>,
    thread: Option<JoinHandle<()>>,
    /// Whether PipeWire settled on a format.
    format: bool,
    /// The newest timestamp.
    pts: i64,
}

impl Viewer {
    /// A separate client of the production camera service. It has no
    /// handle to the source, and must find it as other applications do.
    pub(in crate::camera) fn service() -> Self {
        isolated();
        pw::init();
        let mut published = None;
        until("The camera service didn't publish its source", || {
            let found = nodes(&node_name(), None);
            assert!(found.len() <= 1, "duplicate camera");
            published = found.first().copied();
            published.is_some()
        });
        Self::open(published.unwrap(), SIZES[2])
    }

    pub(in crate::camera) fn removed() {
        until("The camera service kept the node", || {
            nodes(&node_name(), None).is_empty()
        });
    }

    /// Check every frame, including those delivered during an approval
    /// transition. The service test encodes a noisy, nearly uniform grey.
    pub(in crate::camera) fn check_light(&mut self, allowed: Option<u8>) -> (usize, usize) {
        let (mut dark, mut lit) = (0, 0);
        while let Some(message) = self.next(Duration::ZERO) {
            match message {
                Heard::Failed(reason) => panic!("Viewer failed: {reason}"),
                Heard::Active => {}
                Heard::Format { size, .. } => {
                    assert_eq!(size, self.size);
                    self.format = true;
                }
                Heard::Picture(picture) => {
                    assert!(self.format);
                    assert_eq!(picture.pixels.len(), self.size.bytes());
                    if is_black(&picture.pixels, self.size) {
                        dark += 1;
                    } else {
                        let expected =
                            allowed.expect("a viewer received live pixels without approval");
                        let index =
                            (self.size.height / 2 * self.size.width + self.size.width / 2) as usize;
                        assert!(
                            picture.pixels[index].abs_diff(expected) < 10,
                            "stale picture"
                        );
                        lit += 1;
                    }
                }
            }
        }
        (dark, lit)
    }

    fn open(camera: u32, size: Size) -> Self {
        Self::connect(camera, size, false)
    }

    fn connect(camera: u32, size: Size, probe_first: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (tell, heard) = mpsc::sync_channel(32);
        let thread = std::thread::spawn({
            let stop = stop.clone();
            move || watch(camera, size, &stop, tell, probe_first)
        });
        Self {
            size,
            stop,
            heard,
            thread: Some(thread),
            format: false,
            pts: 0,
        }
    }

    fn next(&mut self, wait: Duration) -> Option<Heard> {
        match self.heard.recv_timeout(wait) {
            Ok(heard) => {
                if let Heard::Picture(seen) = &heard {
                    let pts = seen.pts.expect("A buffer without its time");
                    assert!(
                        pts > 0 && pts >= self.pts,
                        "The buffers' times went back from {} to {pts}",
                        self.pts
                    );
                    self.pts = pts;
                }
                Some(heard)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => self.died(),
        }
    }

    /// The viewer's thread ended by itself: its panic is the test's.
    fn died(&mut self) -> ! {
        match self.thread.take().map(JoinHandle::join) {
            Some(Err(panic)) => std::panic::resume_unwind(panic),
            _ => panic!("The viewer ended"),
        }
    }

    /// The next picture within `wait`, checked. Whether it isn't black.
    fn picture(&mut self, wait: Duration, picture: Option<&[u8]>) -> Option<bool> {
        let until = Instant::now() + wait;
        loop {
            match self.next(until.saturating_duration_since(Instant::now()))? {
                Heard::Format {
                    size,
                    range,
                    matrix,
                } => {
                    assert_eq!(size, self.size, "PipeWire settled on another size");
                    assert_eq!(
                        (range, matrix),
                        (
                            sys::SPA_VIDEO_COLOR_RANGE_16_235,
                            sys::SPA_VIDEO_COLOR_MATRIX_BT709
                        ),
                        "The camera's colours got lost"
                    );
                    self.format = true;
                }
                Heard::Active => {}
                Heard::Failed(why) => panic!("The viewer failed: {why}"),
                Heard::Picture(seen) => {
                    assert!(self.format, "A picture came before its format");
                    return Some(seen.check(self.size, picture));
                }
            }
        }
    }

    /// Everything that came, each one checked.
    fn drain(&mut self, picture: Option<&[u8]>) -> usize {
        let mut shown = 0;
        while let Some(was) = self.picture(Duration::ZERO, picture) {
            shown += usize::from(was);
        }
        shown
    }

    /// Waits for a black picture, while each must be black or `picture`.
    fn black(&mut self, what: &str, picture: Option<&[u8]>) {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if self.picture(Duration::from_millis(20), picture) == Some(false) {
                return;
            }
        }
        panic!("{what}");
    }

    /// Why PipeWire says this viewer can't have the camera, if it said so
    /// within `wait`. It must never settle on a format.
    fn refused(&mut self, wait: Duration) -> Option<String> {
        match self.next(wait)? {
            Heard::Failed(why) => Some(why),
            Heard::Format { size, .. } => {
                panic!("PipeWire settled on {}x{}", size.width, size.height)
            }
            Heard::Active => panic!("A link of another size works"),
            Heard::Picture(_) => panic!("A viewer of another size got pictures"),
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let Some(thread) = self.thread.take() else {
            return;
        };
        if let (Err(panic), false) = (thread.join(), std::thread::panicking()) {
            std::panic::resume_unwind(panic);
        }
    }
}

/// Shows `picture` until the viewer has it. Everything else it sees must be
/// black.
fn shows(camera: &mut LinuxCamera, viewer: &mut Viewer, size: usize, picture: &[u8]) -> bool {
    (0..250).any(|_| {
        camera.show(size, &mut |to| to.copy_from_slice(picture));
        std::thread::sleep(Duration::from_millis(20));
        viewer.drain(Some(picture)) > 0
    })
}

fn watch(
    camera: u32,
    size: Size,
    stop: &AtomicBool,
    tell: mpsc::SyncSender<Heard>,
    probe_first: bool,
) {
    // Keep the PipeWire callback nonblocking. Fail the test outside the
    // callback if we cannot inspect every frame, including a joiner's first.
    let overrun = Rc::new(Cell::new(false));
    let tell = Rc::new({
        let overrun = overrun.clone();
        move |heard| {
            if let Err(mpsc::TrySendError::Full(_)) = tell.try_send(heard) {
                overrun.set(true);
            }
        }
    });
    let main = MainLoopRc::new(None).unwrap();
    // As capture's loop: entered for as long as anything of it lives.
    // SAFETY: left below, on this thread, after everything else is gone.
    unsafe { main.loop_().enter() };
    let core = ContextRc::new(&main, None)
        .unwrap()
        .connect_rc(None)
        .unwrap();
    // Ports by id: their node and whether they send.
    let ports = Rc::new(RefCell::new(Vec::<(u32, u32, bool)>::new()));
    let probe = Rc::new(Cell::new(None));
    let probe_ended = Rc::new(Cell::new(!probe_first));
    let registry = core.get_registry_rc().unwrap();
    let _ports = registry
        .add_listener_local()
        .global({
            let ports = ports.clone();
            let (probe, probe_ended) = (probe.clone(), probe_ended.clone());
            move |global| {
                let Some(props) = global.props else {
                    return;
                };
                if !probe_ended.get()
                    && matches!(global.type_, ObjectType::Link)
                    && props
                        .get(*pw::keys::LINK_OUTPUT_NODE)
                        .and_then(|s| s.parse().ok())
                        == Some(camera)
                {
                    probe.set(Some(global.id));
                }
                if !matches!(global.type_, ObjectType::Port) {
                    return;
                }
                let node = props
                    .get(*pw::keys::NODE_ID)
                    .and_then(|id| id.parse::<u32>().ok());
                let out = props.get(*pw::keys::PORT_DIRECTION) == Some("out");
                if let Some(node) = node {
                    ports.borrow_mut().push((global.id, node, out));
                }
            }
        })
        .global_remove({
            let (probe, probe_ended) = (probe.clone(), probe_ended.clone());
            move |id| {
                if probe.get() == Some(id) {
                    probe_ended.set(true);
                }
            }
        })
        .register();
    let stream = StreamRc::new(
        core.clone(),
        "em-test-viewer",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Camera",
            *pw::keys::NODE_NAME => "em-test-viewer",
            *pw::keys::APP_NAME => "Call Studio",
        },
    )
    .unwrap();
    // As programs do, it asks for the time of every buffer.
    let meta = header().unwrap();
    let _events = stream
        .add_local_listener_with_user_data(VideoInfoRaw::default())
        .state_changed({
            let tell = tell.clone();
            move |_, _, _, state| {
                if let StreamState::Error(why) = state {
                    tell(Heard::Failed(format!("stream: {why}")));
                }
            }
        })
        .param_changed({
            let tell = tell.clone();
            move |stream, info, id, param| {
                let (true, Some(param)) = (id == ParamType::Format.as_raw(), param) else {
                    return;
                };
                if info.parse(param).is_err() {
                    tell(Heard::Failed("an unreadable format".into()));
                    return;
                }
                let Rectangle { width, height } = info.size();
                tell(Heard::Format {
                    size: Size { width, height },
                    range: info.color_range(),
                    matrix: info.color_matrix(),
                });
                if let Ok(meta) = pod(&meta) {
                    let _ = stream.update_params(&mut [meta]);
                }
            }
        })
        .process({
            let tell = tell.clone();
            move |stream, info| {
                let Some(mut buffer) = stream.dequeue_buffer() else {
                    return;
                };
                let pts = buffer.find_meta::<MetaHeader>().map(MetaHeader::pts);
                let Some(data) = buffer.datas_mut().first_mut() else {
                    return;
                };
                let chunk = data.chunk();
                let (offset, length, stride) = (
                    chunk.offset() as usize,
                    chunk.size() as usize,
                    chunk.stride(),
                );
                if length == 0 {
                    return;
                }
                let Some(pixels) = data.data().and_then(|d| d.get(offset..offset + length)) else {
                    return;
                };
                let Rectangle { width, height } = info.size();
                tell(Heard::Picture(Seen {
                    width,
                    height,
                    stride,
                    pixels: pixels.to_vec(),
                    pts,
                }));
            }
        })
        .register()
        .unwrap();
    let asked = encode(pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        pod::property!(Key::MediaType, Id, MediaType::Video),
        pod::property!(Key::MediaSubtype, Id, MediaSubtype::Raw),
        pod::property!(Key::VideoFormat, Id, VideoFormat::NV12),
        pod::property!(
            Key::VideoSize,
            Rectangle,
            Rectangle {
                width: size.width,
                height: size.height,
            }
        ),
    ))
    .unwrap();
    // Not linked by the session manager: by hand below, as pw-link would.
    stream
        .connect(
            Direction::Input,
            None,
            StreamFlags::MAP_BUFFERS,
            &mut [pod(&asked).unwrap()],
        )
        .unwrap();
    // The listener goes before its link.
    let mut link: Option<(LinkListener, Link)> = None;
    let mut probing = false;
    while !stop.load(Ordering::Relaxed) && !overrun.get() {
        // SAFETY: entered above, on this thread.
        unsafe {
            main.loop_()
                .iterate_unguarded(Timeout::Finite(Duration::from_millis(10)))
        };
        let me = stream.node_id();
        let ready = matches!(stream.state(), StreamState::Paused | StreamState::Streaming);
        if link.is_some() || me == u32::MAX || !ready || (probing && !probe_ended.get()) {
            continue;
        }
        let port = |node: u32, out: bool| {
            let ports = ports.borrow();
            let port = ports.iter().find(|p| (p.1, p.2) == (node, out));
            port.map(|p| p.0)
        };
        if let (Some(output), Some(input)) = (port(camera, true), port(me, false)) {
            let made = core
                .create_object::<Link>(
                    "link-factory",
                    &properties! {
                        *pw::keys::LINK_OUTPUT_NODE => camera.to_string(),
                        *pw::keys::LINK_OUTPUT_PORT => output.to_string(),
                        *pw::keys::LINK_INPUT_NODE => me.to_string(),
                        *pw::keys::LINK_INPUT_PORT => input.to_string(),
                        *pw::keys::OBJECT_LINGER => "false",
                    },
                )
                .unwrap();
            if !probe_ended.get() {
                // Queue creation and removal in the same write. Wait for
                // both registry events before making the lasting link.
                drop(made);
                probing = true;
                continue;
            }
            let events = made
                .add_listener_local()
                .info({
                    let tell = tell.clone();
                    move |info| {
                        tell(match info.state() {
                            LinkState::Active => Heard::Active,
                            LinkState::Error(why) => Heard::Failed(format!("link: {why}")),
                            _ => return,
                        });
                    }
                })
                .register();
            link = Some((events, made));
        }
    }
    if let Some((events, made)) = link {
        drop(events);
        drop(made);
    }
    drop(_events);
    let _ = stream.disconnect();
    drop(stream);
    drop(_ports);
    drop(registry);
    drop(core);
    // SAFETY: entered above, on this thread.
    unsafe { main.loop_().leave() };
    assert!(!overrun.get(), "The test viewer fell behind the camera");
}

#[test]
#[ignore = "requires an isolated PipeWire instance"]
fn a_short_lived_link_does_not_end_this_camera_or_another() {
    isolated();
    let mut first = LinuxCamera::open().unwrap();
    let mut watching = Viewer::open(node(&first), SIZES[2]);
    until("The first reader never arrived", || {
        first.wanted().is_some()
    });
    let reader = first.requested.clone();
    let live = pattern(SIZES[2], 1);
    assert!(shows(&mut first, &mut watching, 2, &live));

    let mut second = LinuxCamera::with(Source::open(format!("{}-other", node_name())).unwrap());
    let mut rejoined = Viewer::connect(node(&second), SIZES[2], true);
    until("The reader could not reopen the second camera", || {
        first.show(2, &mut |to| to.copy_from_slice(&live));
        watching.drain(Some(&live));
        for camera in [&first, &second] {
            assert_eq!(camera.source.shared.lock().error, None);
        }
        second.wanted().is_some()
    });
    rejoined.black("The second camera never resumed", None);
    let next = pattern(SIZES[2], 2);
    assert!(shows(&mut second, &mut rejoined, 2, &next));
    assert_eq!(first.wanted().unwrap().programs, reader);
    assert!(shows(&mut first, &mut watching, 2, &live));
}

#[test]
#[ignore = "requires an isolated PipeWire instance"]
fn connected_viewer_receives_only_requested_frames() {
    isolated();
    let mut camera = LinuxCamera::open().unwrap();
    let mut viewer = Viewer::open(node(&camera), SIZES[1]);
    until("PipeWire viewer missing", || {
        camera
            .wanted()
            .is_some_and(|taken| taken.size == 1 && taken.programs.len() == 1)
    });
    // Black at its own size until there is a picture.
    viewer.black("The viewer got no black picture", None);
    assert_eq!(
        crate::camera::delivered(),
        None,
        "black is not a live camera"
    );
    let white = pattern(SIZES[1], 0);
    assert!(
        shows(&mut camera, &mut viewer, 1, &white),
        "The viewer did not receive the picture"
    );
    // An extra callback between our own ticks would cause black flashes.
    // Keep drawing and check every frame after the first live one.
    let mut live = 0;
    until("The picture stopped", || {
        camera.show(1, &mut |to| to.copy_from_slice(&white));
        while let Some(shown) = viewer.picture(Duration::ZERO, Some(&white)) {
            assert!(shown, "Black frame during continuous playback");
            live += 1;
        }
        live >= 12
    });
    let (width, height, rate) = crate::camera::delivered().expect("no live camera measurement");
    assert_eq!((width, height), (SIZES[1].width, SIZES[1].height));
    assert!(rate > 0);
    // A picture of another size is never drawn, and the viewer sees black.
    camera.show(0, &mut |_| panic!("drew a size nobody asked for"));
    viewer.black("The picture stayed", Some(&white));
    assert_eq!(
        crate::camera::delivered(),
        None,
        "withdrawn pictures are not live"
    );
    // PipeWire 1.0 also pauses a stream when it flushes. The same link
    // must keep sending black and resume with only the new approval's
    // picture, even if the service keeps clearing while it waits.
    let reader = camera.requested.clone();
    for round in 1..=3 {
        camera.clear();
        viewer.black("The camera stopped sending black", None);
        let next = pattern(SIZES[1], round);
        assert!(
            shows(&mut camera, &mut viewer, 1, &next),
            "The camera stayed paused after withdrawing a picture"
        );
        camera.clear();
        viewer.black("The viewer kept the withdrawn picture", Some(&next));
        assert_eq!(camera.wanted().unwrap().programs, reader);
    }
    drop(viewer);
    until("The viewer stayed", || camera.wanted().is_none());
    camera.show(1, &mut |_| panic!("camera with no viewer"));
}

#[test]
#[ignore = "requires an isolated PipeWire instance"]
fn viewer_negotiates_each_offered_size_and_comes_back_at_another() {
    isolated();
    let mut camera = LinuxCamera::open().unwrap();
    let node = node(&camera);
    // Up, down and back: each viewer comes after the last one left.
    for (round, index) in [2, 0, 1, 2, 0].into_iter().enumerate() {
        let size = SIZES[index];
        let mut viewer = Viewer::open(node, size);
        until("The camera didn't take the viewer's size", || {
            camera.wanted().is_some_and(|taken| taken.size == index)
        });
        // Nothing of the last viewer's picture or size: black first.
        viewer.black("The viewer got no black picture", None);
        let picture = pattern(size, round as u8);
        assert!(
            shows(&mut camera, &mut viewer, index, &picture),
            "The viewer did not receive a {}x{} picture",
            size.width,
            size.height
        );
        drop(viewer);
        until("The viewer stayed", || camera.wanted().is_none());
    }
}

#[test]
#[ignore = "requires an isolated PipeWire instance"]
fn viewer_that_comes_back_sees_nothing_from_before() {
    isolated();
    let mut camera = LinuxCamera::open().unwrap();
    let node = node(&camera);
    let size = SIZES[1];
    let mut first = Viewer::open(node, size);
    until("PipeWire viewer missing", || {
        camera.wanted().is_some_and(|taken| taken.size == 1)
    });
    let before = pattern(size, 5);
    assert!(shows(&mut camera, &mut first, 1, &before));
    let previous = camera.requested[0].id.clone();
    // It goes while the picture is fresh, and comes back at the same size
    // before the service draws again.
    drop(first);
    let mut again = Viewer::open(node, size);
    // Removal and creation are asynchronous. Seeing 720p is not enough:
    // the source can still be reporting the previous 720p viewer.
    until("The new viewer didn't replace the old one", || {
        camera.wanted().is_some_and(|taken| {
            taken.size == 1 && taken.programs.len() == 1 && taken.programs[0].id != previous
        })
    });
    // Only black until the service draws for it: nothing of before.
    again.black("The viewer got no black picture", None);
    std::thread::sleep(Duration::from_millis(200));
    again.drain(None);
    let after = pattern(size, 6);
    assert!(shows(&mut camera, &mut again, 1, &after));
    drop(again);
    until("The viewer stayed", || camera.wanted().is_none());
}

#[test]
#[ignore = "requires an isolated PipeWire instance"]
fn second_viewer_sees_nothing_until_let_in() {
    isolated();
    let mut camera = LinuxCamera::open().unwrap();
    let node = node(&camera);
    let size = SIZES[2];
    let mut first = Viewer::open(node, size);
    until("PipeWire viewer missing", || {
        camera
            .wanted()
            .is_some_and(|taken| taken.programs.len() == 1)
    });
    let before = pattern(size, 1);
    assert!(shows(&mut camera, &mut first, 2, &before));

    // The service goes on showing pictures until it hears of the second.
    let mut second = Viewer::open(node, size);
    let refused = (0..250).any(|_| {
        let mut drew = false;
        camera.show(2, &mut |to| {
            drew = true;
            to.copy_from_slice(&before);
        });
        std::thread::sleep(Duration::from_millis(20));
        !drew
    });
    assert!(refused, "The camera drew on after another viewer came");
    first.black("The first viewer kept the picture", Some(&before));
    // The second one gets black, and never the picture before it came.
    second.black("The second viewer got no black picture", None);
    camera.show(2, &mut |_| panic!("drew for a viewer nobody let in"));
    assert_eq!(second.drain(None), 0);

    // Both are let in.
    until("The second viewer missing", || {
        camera
            .wanted()
            .is_some_and(|taken| taken.programs.len() == 2)
    });
    assert_eq!(second.drain(None), 0);
    let after = pattern(size, 2);
    assert!(shows(&mut camera, &mut second, 2, &after));
    assert!(shows(&mut camera, &mut first, 2, &after));

    // The service takes it back: words, then the still picture.
    camera.say(2, "Answer the question on your iPad");
    first.black("The picture stayed after a no", Some(&after));
    second.black("The picture stayed after a no", Some(&after));
    drop(second);
    until("The second viewer stayed", || {
        camera
            .wanted()
            .is_some_and(|taken| taken.programs.len() == 1)
    });
    drop(first);
    until("The first viewer stayed", || camera.wanted().is_none());
}

#[test]
#[ignore = "requires an isolated PipeWire instance"]
fn unsupported_size_is_never_claimed() {
    isolated();
    let mut camera = LinuxCamera::open().unwrap();
    let node = node(&camera);
    let mut odd = Viewer::open(
        node,
        Size {
            width: 800,
            height: 600,
        },
    );
    // PipeWire tried the link and said it can't work.
    let mut refused = None;
    for _ in 0..250 {
        assert!(camera.wanted().is_none(), "The camera claimed 800x600");
        camera.show(2, &mut |_| panic!("drew for a size nobody can take"));
        refused = odd.refused(Duration::from_millis(20));
        if refused.is_some() {
            break;
        }
    }
    assert!(refused.is_some(), "PipeWire never refused 800x600");
    for _ in 0..25 {
        assert!(camera.wanted().is_none(), "The camera claimed 800x600");
        camera.show(2, &mut |_| panic!("drew for a size nobody can take"));
        // Only more refusals, and the viewer still runs.
        while odd.refused(Duration::from_millis(20)).is_some() {}
    }
    drop(odd);
    // The camera still serves a size it offers.
    let mut viewer = Viewer::open(node, SIZES[2]);
    until("PipeWire viewer missing", || {
        camera.wanted().is_some_and(|taken| taken.size == 2)
    });
    assert!(shows(&mut camera, &mut viewer, 2, &pattern(SIZES[2], 4)));
}

#[test]
#[ignore = "requires an isolated PipeWire instance"]
fn camera_comes_back_alone_after_pipewire_removes_its_node() {
    isolated();
    let mut camera = LinuxCamera::open().unwrap();
    let shared = camera.source.shared.clone();
    let old = shared.lock().node.expect("open must wait for publication");
    assert_eq!(nodes(&node_name(), None), vec![old]);
    let size = SIZES[2];
    let mut viewer = Viewer::open(old, size);
    until("PipeWire viewer missing", || {
        camera.wanted().is_some_and(|taken| taken.size == 2)
    });
    let before = pattern(size, 7);
    assert!(shows(&mut camera, &mut viewer, 2, &before));

    // Another program removes the node. Its viewers and their size are gone
    // at once, before the service looks again.
    assert!(nodes(&node_name(), Some(old)).is_empty());
    until("The camera didn't notice", || shared.lock().error.is_some());
    camera.show(2, &mut |_| panic!("drew for a node that is gone"));
    assert!(camera.wanted().is_none(), "The camera kept its viewers");
    drop(viewer);

    // Made again under its name, and only once.
    let mut new = None;
    until("The camera didn't come back", || {
        assert!(camera.wanted().is_none(), "A viewer of the old node counts");
        new = shared.lock().node.filter(|&node| node != old);
        new.is_some()
    });
    let new = new.unwrap();
    assert!(shared.lock().error.is_none());
    assert_eq!(
        nodes(&node_name(), None),
        vec![new],
        "Not exactly one camera"
    );

    let mut viewer = Viewer::open(new, size);
    until("PipeWire viewer of the new node missing", || {
        camera.wanted().is_some_and(|taken| taken.size == 2)
    });
    viewer.black("The new node's viewer got no black picture", None);
    assert!(shows(&mut camera, &mut viewer, 2, &pattern(size, 8)));
    drop(viewer);
    until("The viewer stayed", || camera.wanted().is_none());
}
