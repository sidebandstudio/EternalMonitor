use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use eternal_wire::camera::spare::spares;
use eternal_wire::camera::wire::{
    write_piece, Doing, Missing, Report, Side, Wanted, MISSING, REPORT,
};
use eternal_wire::v2::media::MediaHeader;
use ffmpeg_next::codec::{encoder, Context, Id};
use ffmpeg_next::format::Pixel;
use ffmpeg_next::picture::Type;
use ffmpeg_next::{Dictionary, Packet, Rational};

use super::receiver::Message;
use super::*;

const PIECE_BYTES: usize = 1200;
const PICTURE_TIME: Duration = Duration::from_millis(33);
const PATIENCE: Duration = Duration::from_secs(30);

/// A device's camera: pictures of one light each, encoded and cut in pieces.
struct TestCamera {
    encoder: encoder::video::Encoder,
    size: (u32, u32),
    epoch: u32,
    picture: u32,
    needs_whole: bool,
    /// Whether it sends spare pieces, too.
    has_spares: bool,
    /// The pieces sent, for those asked for again.
    sent: BTreeMap<u32, Vec<Vec<u8>>>,
}

impl TestCamera {
    fn new((width, height): (u32, u32), epoch: u32) -> Self {
        ffmpeg_next::init().unwrap();
        let codec = encoder::find(Id::H264).expect("an H.264 encoder");
        let mut video = Context::new_with_codec(codec).encoder().video().unwrap();
        video.set_width(width);
        video.set_height(height);
        video.set_format(Pixel::YUV420P);
        video.set_time_base(Rational(1, 30));
        video.set_bit_rate(4_000_000);
        video.set_gop(u32::MAX >> 1);
        video.set_max_b_frames(0);
        let mut options = Dictionary::new();
        options.set("preset", "ultrafast");
        options.set("tune", "zerolatency");
        options.set("forced-idr", "1");
        Self {
            encoder: video.open_with(options).unwrap(),
            size: (width, height),
            epoch,
            picture: 0,
            needs_whole: true,
            has_spares: false,
            sent: BTreeMap::new(),
        }
    }

    fn with_spares(self) -> Self {
        Self {
            has_spares: true,
            ..self
        }
    }

    /// The next picture's pieces, each with its type.
    fn next(&mut self, light: u8) -> Vec<Message> {
        let (width, height) = self.size;
        let mut frame = Video::new(Pixel::YUV420P, width, height);
        frame.data_mut(0).fill(light);
        // Noise that no encoder can leave out, so that there are pieces to
        // lose. It is as light as the rest on the whole.
        for (at, dot) in frame.data_mut(0).iter_mut().enumerate() {
            let noise = (at as u32).wrapping_mul(2_654_435_761 ^ self.picture) >> 29;
            *dot = dot.wrapping_add(noise as u8).wrapping_sub(3);
        }
        frame.data_mut(1).fill(128);
        frame.data_mut(2).fill(128);
        frame.set_pts(Some(i64::from(self.picture)));
        frame.set_kind(if std::mem::take(&mut self.needs_whole) {
            Type::I
        } else {
            Type::None
        });
        self.encoder.send_frame(&frame).unwrap();
        let mut packet = Packet::empty();
        self.encoder.receive_packet(&mut packet).unwrap();
        self.picture += 1;

        let pieces: Vec<_> = packet.data().unwrap().chunks(PIECE_BYTES).collect();
        let header = |index: usize| MediaHeader {
            session_id: 1,
            stream_epoch: self.epoch,
            frame_seq: self.picture,
            frag_index: index as u16,
            frag_count: pieces.len() as u16,
            is_keyframe: packet.is_key(),
            is_retransmit: false,
            capture_ts_us: u64::from(self.picture) * 33_333,
            payload_len: 0,
        };
        let pieces: Vec<_> = pieces
            .iter()
            .enumerate()
            .map(|(index, piece)| write_piece(&header(index), piece))
            .collect();
        self.sent.insert(self.picture, pieces.clone());
        let spares = self.has_spares.then(|| spares(&pieces));
        let spares = spares.into_iter().flatten().map(|body| (SPARE, body));
        let pieces = pieces.into_iter().map(|body| (PIECE, body));
        pieces.chain(spares).collect()
    }

    /// What the device sends after a message from the PC.
    fn hears(&mut self, kind: u8, body: &[u8]) -> Vec<Message> {
        match kind {
            MISSING => {
                let missing = Missing::read(body).unwrap();
                assert_eq!(missing.epoch, self.epoch);
                let sent = &self.sent[&missing.picture];
                let again = |piece: u16| {
                    let mut body = sent[usize::from(piece)].clone();
                    body[0] |= eternal_wire::v2::media::MEDIA_FLAG_RETRANSMIT;
                    (PIECE, body)
                };
                if missing.pieces == 0 {
                    return (0..sent.len() as u16).map(again).collect();
                }
                assert_eq!(usize::from(missing.pieces), sent.len());
                missing.missing.into_iter().map(again).collect()
            }
            REPORT => {
                self.needs_whole |= Report::read(body).unwrap().needs_whole_picture;
                Vec::new()
            }
            other => panic!("the camera can't use {other:#x}"),
        }
    }
}

/// A network with a delay, on a clock of its own.
struct Network {
    now: Instant,
    /// By arrival, then by order.
    to_pc: BTreeMap<(Instant, u64), Message>,
    to_device: BTreeMap<(Instant, u64), Message>,
    order: u64,
}

struct Outcome {
    /// The light of each picture shown.
    shown: Vec<u8>,
    /// The longest time without a new one.
    longest: Duration,
    /// How often that was over 50 ms, which a person sees.
    late: usize,
    /// All pieces sent, with those sent again.
    pieces: u64,
    lost: u64,
    again: u64,
    whole_asked: usize,
    round_trip: Duration,
    /// The last report.
    report: Report,
}

const DELAY: Duration = Duration::from_millis(3);
/// A short wait lasts this long on Windows.
const WAIT: Duration = Duration::from_millis(16);

/// Sends `pictures` through a network that loses what `lost` names, by a
/// piece's order of sending.
fn send_through(pictures: u32, mut lost: impl FnMut(u64) -> bool) -> Outcome {
    let camera = TestCamera::new((640, 480), 1);
    send_from(camera, pictures, DELAY, |piece, now| {
        (!lost(piece)).then_some(now + DELAY)
    })
}

/// `arrives` says when a piece sent now is there, if it arrives. What the PC
/// says takes `back`.
fn send_from(
    mut camera: TestCamera,
    pictures: u32,
    back: Duration,
    mut arrives: impl FnMut(u64, Instant) -> Option<Instant>,
) -> Outcome {
    let start = Instant::now();
    let mut network = Network {
        now: start,
        to_pc: BTreeMap::new(),
        to_device: BTreeMap::new(),
        order: 0,
    };
    let mut receiver = Receiver::new(1, start).unwrap();
    let mut picture = Video::empty();
    let mut outcome = Outcome {
        shown: Vec::new(),
        longest: Duration::ZERO,
        late: 0,
        pieces: 0,
        lost: 0,
        again: 0,
        whole_asked: 0,
        round_trip: Duration::ZERO,
        report: Report {
            epoch: 0,
            newest: 0,
            received: 0,
            missed: 0,
            needs_whole_picture: false,
        },
    };
    let mut shown_at: Option<Instant> = None;
    let mut show = |picture: &Video, now: Instant, outcome: &mut Outcome| {
        outcome.shown.push(light(picture));
        let since = shown_at.replace(now).map_or(Duration::ZERO, |at| now - at);
        outcome.longest = outcome.longest.max(since);
        outcome.late += usize::from(since > Duration::from_millis(50));
    };
    let mut next_picture = start;
    let mut tick_at = start;
    let mut made = 0;
    let (mut sent, mut lost, mut again) = (0, 0, 0);
    let mut send = |network: &mut Network, pieces: Vec<Message>| {
        for piece in pieces {
            network.order += 1;
            sent += 1;
            if let Some(at) = arrives(network.order, network.now) {
                network.to_pc.insert((at, network.order), piece);
            } else {
                lost += 1;
            }
        }
    };
    // Half a second after the last picture, everything has arrived or never
    // will.
    while made < pictures || network.now < next_picture + Duration::from_millis(500) {
        network.now += Duration::from_millis(1);
        let now = network.now;
        if made < pictures && now >= next_picture {
            next_picture += PICTURE_TIME;
            made += 1;
            let pieces = camera.next(light_of(made));
            send(&mut network, pieces);
        }
        while let Some((&(at, order), _)) = network.to_device.first_key_value() {
            if at > now {
                break;
            }
            let (kind, body) = network.to_device.remove(&(at, order)).unwrap();
            let pieces = camera.hears(kind, &body);
            again += pieces.len() as u64;
            send(&mut network, pieces);
        }
        let mut shown = false;
        if now >= tick_at {
            tick_at = now + WAIT;
            shown = receiver.tick(now, &mut picture);
        }
        while let Some((&(at, order), _)) = network.to_pc.first_key_value() {
            if at > now {
                break;
            }
            let (kind, body) = network.to_pc.remove(&(at, order)).unwrap();
            shown |= receiver.piece(kind, &body, now, &mut picture);
            if std::mem::take(&mut shown) {
                show(&picture, now, &mut outcome);
            }
        }
        if shown {
            show(&picture, now, &mut outcome);
        }
        for (kind, body) in receiver.messages() {
            if kind == REPORT {
                outcome.report = Report::read(&body).unwrap();
                outcome.whole_asked += usize::from(outcome.report.needs_whole_picture);
            }
            network.order += 1;
            let at = (now + back, network.order);
            network.to_device.insert(at, (kind, body));
        }
    }
    outcome.round_trip = receiver.round_trip();
    (outcome.pieces, outcome.lost, outcome.again) = (sent, lost, again);
    outcome
}

/// Each picture is a little lighter than the one before.
fn light_of(picture: u32) -> u8 {
    40 + (picture % 160) as u8
}

fn light(picture: &Video) -> u8 {
    let (width, stride) = (picture.width() as usize, picture.stride(0));
    let rows = picture
        .data(0)
        .chunks(stride)
        .take(picture.height() as usize);
    let sum: u64 = rows
        .flat_map(|row| &row[..width])
        .map(|dot| u64::from(*dot))
        .sum();
    (sum / (width as u64 * u64::from(picture.height()))) as u8
}

/// Which of the pictures sent were shown, by their light.
fn numbers(shown: &[u8], pictures: u32) -> Vec<u32> {
    let mut from = 1;
    shown
        .iter()
        .map(|light| {
            let found = (from..=pictures)
                .find(|picture| light_of(*picture).abs_diff(*light) <= 1)
                .unwrap_or_else(|| panic!("{light} after picture {from} is none of those sent"));
            from = found;
            found
        })
        .collect()
}

#[test]
fn every_picture_arrives_when_nothing_is_lost() {
    let outcome = send_through(60, |_| false);
    assert_eq!(outcome.shown.len(), 60);
    let shown = numbers(&outcome.shown, 60);
    assert!(shown.last() >= Some(&59), "{shown:?}");
    // Only because the first picture was still on its way.
    assert!(outcome.whole_asked <= 1, "{}", outcome.whole_asked);
}

#[test]
fn a_lost_piece_is_sent_again_in_time() {
    // Every twentieth piece, also of those sent again.
    let outcome = send_through(90, |piece| piece % 20 == 0);
    // Without a picture's last piece, it comes together with the next one, and
    // only the newer of the two is shown.
    assert!(outcome.shown.len() >= 80, "{}", outcome.shown.len());
    // The next picture shows that the last piece is lost; then two waits.
    assert!(outcome.longest <= 3 * PICTURE_TIME, "{:?}", outcome.longest);
    let shown = numbers(&outcome.shown, 90);
    assert!(shown.last() >= Some(&89), "{shown:?}");
    assert!(outcome.whole_asked <= 1, "{}", outcome.whole_asked);
    // Three there, three back, and the millisecond this clock counts in.
    let round_trip = outcome.round_trip.as_millis();
    assert!((5..=12).contains(&round_trip), "{round_trip}");
}

/// Each way takes 40 ms: far, or a phone's own network.
#[test]
fn a_lost_piece_is_sent_again_in_time_on_a_long_way() {
    let way = Duration::from_millis(40);
    let camera = TestCamera::new((640, 480), 1);
    let outcome = send_from(camera, 150, way, |piece, now| {
        (piece % 60 != 0).then_some(now + way)
    });
    // What builds on it waits so long, too, and comes with it.
    let longest = 2 * way + 3 * PICTURE_TIME;
    assert!(outcome.longest <= longest, "{:?}", outcome.longest);
    assert!(outcome.whole_asked <= 2, "{}", outcome.whole_asked);
}

/// What was sent again in time was still missing at first, and one that never
/// came is missing once.
#[test]
fn the_report_counts_what_was_missing_at_the_first_try() {
    let outcome = send_through(150, |piece| piece % 20 == 0);
    let Report {
        received, missed, ..
    } = outcome.report;
    let first = outcome.pieces - outcome.again;
    assert!(first.abs_diff(u64::from(received + missed)) <= first / 20);
    let share = f64::from(missed) / f64::from(received + missed);
    assert!((0.03..=0.07).contains(&share), "{share}");

    let outcome = send_through(90, |_| false);
    assert_eq!(outcome.report.missed, 0);
}

/// Then nobody waits for the way there and back, however long it is.
#[test]
fn a_spare_piece_stands_in_for_a_lost_one() {
    for way in [DELAY, Duration::from_millis(80)] {
        let camera = TestCamera::new((640, 480), 1).with_spares();
        let outcome = send_from(camera, 90, way, |piece, now| {
            (piece % 41 != 0).then_some(now + way)
        });
        assert_eq!(outcome.shown.len(), 90);
        assert_eq!(outcome.late, 0, "{:?}", outcome.longest);
        assert_eq!(outcome.again, 0);
        // The device still hears how good the network is.
        assert!(outcome.report.missed > 0);
    }
}

#[test]
fn nothing_but_broken_pictures_is_not_asked_for_without_end() {
    let start = Instant::now();
    let mut camera = TestCamera::new((640, 480), 1);
    let mut receiver = Receiver::new(1, start).unwrap();
    let mut picture = Video::empty();
    let mut asked = 0;
    for at in 0..200 {
        let now = start + Duration::from_millis(5 * at);
        let pieces = camera.next(90);
        receiver.piece(PIECE, &pieces[0].1, now, &mut picture);
        receiver.tick(now, &mut picture);
        asked += receiver
            .messages()
            .filter(|(kind, _)| *kind == MISSING)
            .count();
    }
    assert!((1..=660).contains(&asked), "{asked}");
}

#[test]
fn a_piece_out_of_order_is_not_sent_again() {
    let camera = TestCamera::new((640, 480), 1);
    let outcome = send_from(camera, 90, DELAY, |piece, now| {
        Some(now + DELAY + Duration::from_millis(piece * 7 % 5))
    });
    assert_eq!(outcome.shown.len(), 90);
    assert_eq!(outcome.again, 0);
}

#[test]
fn a_picture_of_which_nothing_came_is_sent_again() {
    // At this rate a picture is 11 pieces or so: some are gone as a whole.
    let outcome = send_through(90, |piece| (300..316).contains(&piece));
    assert_eq!(outcome.shown.len(), 90);
    assert!(outcome.whole_asked <= 1, "{}", outcome.whole_asked);
}

#[test]
fn after_a_gap_it_goes_on_with_a_whole_picture() {
    let outcome = send_through(90, |piece| (400..700).contains(&piece));
    assert!(outcome.whole_asked >= 1);
    assert!(outcome.shown.len() >= 45, "{}", outcome.shown.len());
    // No picture that builds on a lost one: each is as light as it was sent.
    let shown = numbers(&outcome.shown, 90);
    assert!(shown.last() >= Some(&89), "{shown:?}");
}

#[test]
fn pictures_from_before_and_from_nowhere_are_nothing() {
    let now = Instant::now();
    let mut receiver = Receiver::new(2, now).unwrap();
    let mut picture = Video::empty();
    let mut old = TestCamera::new((640, 480), 1);
    for (kind, piece) in old.next(90) {
        assert!(!receiver.piece(kind, &piece, now, &mut picture));
    }
    for kind in [PIECE, SPARE] {
        assert!(!receiver.piece(kind, &[], now, &mut picture));
        assert!(!receiver.piece(kind, &[7; 300], now, &mut picture));
    }
    // The device turned: the same camera, with another shape.
    for (epoch, size) in [(2, (640, 480)), (3, (480, 640))] {
        let pieces = TestCamera::new(size, epoch).next(90);
        let shown = pieces
            .iter()
            .filter(|(kind, piece)| receiver.piece(*kind, piece, now, &mut picture))
            .count();
        assert_eq!(shown, 1);
        assert_eq!((picture.width(), picture.height()), size);
    }
}

/// The pieces of six pictures, from the app in the iPad simulator: red on the
/// left, a little lighter each time, and blue on the right.
#[test]
fn pictures_of_an_ipad_arrive_with_their_colours() {
    let now = Instant::now();
    let mut receiver = Receiver::new(1, now).unwrap();
    let (mut picture, mut fit) = (Video::empty(), Fit::default());
    let size = SIZES[1];
    let mut to = vec![0; size.bytes()];
    let mut shown = 0;
    for piece in include_str!("../../tests/fixtures/ipad_camera.txt").lines() {
        let byte = |at| u8::from_str_radix(&piece[at..at + 2], 16).unwrap();
        let piece: Vec<_> = (0..piece.len()).step_by(2).map(byte).collect();
        if !receiver.piece(PIECE, &piece, now, &mut picture) {
            continue;
        }
        fit.draw(&picture, size, &mut to).unwrap();
        let (width, rows) = (size.width as usize, size.height as usize);
        let near = |at: usize, expected: [u8; 3]| {
            let colour = (rows + rows / 4) * width + at;
            let seen = [to[rows / 2 * width + at], to[colour], to[colour + 1]];
            let close = seen.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 4);
            assert!(close, "picture {shown}: {seen:?}, not {expected:?}");
        };
        near(width / 4, [63 + shown * 10, 102, 240]);
        near(width * 3 / 4, [32, 240, 118]);
        shown += 1;
    }
    assert_eq!(shown, 6);
}

/// A line of the table: `way` ms each way, and `share` in a thousand lost.
fn measure(way: u64, share: u64, has_spares: bool) -> String {
    let mut random = 7_u64;
    let way = Duration::from_millis(way);
    let mut last = Instant::now();
    let camera = TestCamera {
        has_spares,
        ..TestCamera::new((1920, 1080), 1)
    };
    let outcome = send_from(camera, 600, way, |_, now| {
        // xorshift
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        if (random >> 20) % 1000 < share {
            return None;
        }
        // Wi-Fi delivers unevenly: up to 5 ms more.
        last = last.max(now + way + Duration::from_micros(random % 5000));
        Some(last)
    });
    format!(
        "{:>5} ms  {:>4.1} %  {:>6}  {:>10}  {:>10}  {:>8} ms  {:>11}  {:>6}  {:>5}  {:>5}",
        way.as_millis(),
        share as f64 / 10.0,
        if has_spares { "yes" } else { "no" },
        outcome.shown.len(),
        outcome.late,
        outcome.longest.as_millis(),
        outcome.whole_asked,
        outcome.pieces,
        outcome.lost,
        outcome.again,
    )
}

/// What is left of a camera on a bad network, and what it costs this PC.
#[test]
#[ignore = "measures; cargo test -p eternal-host --lib camera::tests::measure -- --ignored --nocapture"]
fn measure_what_arrives() {
    println!("1920x1080, 30 pictures a second, 20 s");
    println!("each way    lost  spares  shown/600  over 50 ms  longest gap  whole asked  pieces   lost  again");
    // Each on a processor of its own.
    let shares = [0, 10, 20, 50, 100];
    for (way, has_spares) in [3, 15, 40, 80]
        .map(|way| [(way, false), (way, true)])
        .concat()
    {
        std::thread::scope(|scope| {
            for run in shares.map(|share| scope.spawn(move || measure(way, share, has_spares))) {
                println!("{}", run.join().unwrap());
            }
        });
    }

    let mut camera = TestCamera::new((1920, 1080), 1);
    let pieces: Vec<_> = (1..=300).map(|n| camera.next(light_of(n))).collect();
    let mut receiver = Receiver::new(1, Instant::now()).unwrap();
    let (mut picture, mut fit) = (Video::empty(), Fit::default());
    for (size, pieces) in SIZES.into_iter().zip(pieces.chunks(100)) {
        let mut to = vec![0; size.bytes()];
        let started = Instant::now();
        let mut times = 0;
        for (kind, piece) in pieces.iter().flatten() {
            if receiver.piece(*kind, piece, Instant::now(), &mut picture) {
                fit.draw(&picture, size, &mut to).unwrap();
                times += 1;
            }
        }
        println!("{size:?}: {:?} a picture", started.elapsed() / times.max(1));
    }
}

/// A program's side: what it takes, and what it sees. While a test holds the
/// second lock, this PC doesn't get done with a picture.
#[derive(Clone, Default)]
struct TestPrograms(Arc<Mutex<Seen>>, Arc<Mutex<()>>);

#[derive(Default)]
struct Seen {
    /// Which programs take which size.
    takes: Option<(Vec<&'static str>, usize)>,
    /// The programs of the last answer.
    told: Vec<&'static str>,
    /// The words in its picture.
    words: Option<&'static str>,
    /// How often there were words.
    said: usize,
    /// The middle of the last picture; `None` for the still one.
    light: Option<u8>,
    /// How many were begun.
    pictures: usize,
    /// How many of them are done.
    done: usize,
    /// How long this PC needs to show one.
    needs: Duration,
}

impl Programs for TestPrograms {
    fn wanted(&mut self) -> Option<Taken> {
        let mut seen = lock(&self.0);
        let (names, size) = seen.takes.clone()?;
        if seen.told != names {
            (seen.light, seen.words) = (None, None);
            seen.told = names.clone();
        }
        let program = |name: &str| Program {
            id: name.into(),
            name: Some(name.into()),
            file: None,
        };
        Some(Taken {
            size,
            at: Instant::now(),
            programs: names.into_iter().map(program).collect(),
        })
    }

    fn show(&mut self, size: usize, draw: &mut dyn FnMut(&mut [u8])) {
        let mut picture = vec![0; SIZES[size].bytes()];
        draw(&mut picture);
        let middle = SIZES[size].width * SIZES[size].height / 2 + SIZES[size].width / 2;
        lock(&self.0).pictures += 1;
        let needs = lock(&self.0).needs;
        std::thread::sleep(needs);
        drop(lock(&self.1));
        let mut seen = lock(&self.0);
        (seen.light, seen.words) = (Some(picture[middle as usize]), None);
        seen.done += 1;
    }

    fn say(&mut self, _: usize, words: &'static str) {
        let mut seen = lock(&self.0);
        (seen.light, seen.words) = (None, Some(words));
        seen.said += 1;
    }

    fn clear(&mut self) {
        let mut seen = lock(&self.0);
        (seen.light, seen.words) = (None, None);
    }
}

/// A connected device, as the person in front of it decides.
struct TestDevice {
    number: Device,
    camera: Camera,
    inbox: std::sync::mpsc::Receiver<(u8, Vec<u8>)>,
    /// The last wish heard.
    wanted: Wanted,
    films: Option<TestCamera>,
    /// The last answer about another program.
    other: Option<(u32, bool)>,
}

impl TestDevice {
    fn connect(camera: &Camera, name: &str) -> Self {
        static NUMBER: AtomicU64 = AtomicU64::new(1);
        let mut device = Self {
            number: NUMBER.fetch_add(1, Ordering::Relaxed),
            camera: camera.clone(),
            inbox: std::sync::mpsc::channel().1,
            wanted: Wanted::default(),
            films: None,
            other: None,
        };
        device.has_a_new_session(name);
        device
    }

    fn has_a_new_session(&mut self, name: &str) {
        let (send, inbox) = std::sync::mpsc::channel();
        self.inbox = inbox;
        self.camera.came(
            self.number,
            name.into(),
            Box::new(move |kind, body| {
                let _ = send.send((kind, body.to_vec()));
            }),
        );
    }

    fn hear(&mut self) {
        while let Ok((kind, body)) = self.inbox.try_recv() {
            if kind == WANTED {
                self.wanted = Wanted::read(&body).unwrap();
            } else if let Some(films) = &mut self.films {
                for (kind, piece) in films.hears(kind, &body) {
                    self.camera.heard(self.number, kind, &piece);
                }
            }
        }
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let end = Instant::now() + PATIENCE;
        loop {
            self.hear();
            if done(self) {
                return;
            }
            assert!(Instant::now() < end, "waited for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The window learns of it a moment after the device.
    fn shows(&mut self, status: Status) {
        let what = format!("{status:?} in the window");
        self.until(&what, |device| device.camera.shown().status == status);
    }

    fn says(&self, doing: Doing) {
        let state = State {
            wish: self.wanted.wish,
            doing,
            side: Side::Front,
            epoch: self.films.as_ref().map_or(0, |films| films.epoch),
            other: self.other,
        };
        self.camera.heard(self.number, STATE, &state.write());
    }

    fn starts(&mut self, epoch: u32) {
        self.films = Some(TestCamera::new((640, 480), epoch));
        self.says(Doing::On);
    }

    /// Films until the program sees this light.
    fn is_seen(&mut self, programs: &TestPrograms, light: u8) {
        let end = Instant::now() + PATIENCE;
        while lock(&programs.0)
            .light
            .is_none_or(|seen| seen.abs_diff(light) > 6)
        {
            let status = self.camera.shown().status;
            assert!(Instant::now() < end, "never saw the camera: {status:?}");
            self.film(light);
        }
    }

    /// Sends one picture.
    fn film(&mut self, light: u8) {
        for (kind, piece) in self.films.as_mut().unwrap().next(light) {
            self.camera.heard(self.number, kind, &piece);
        }
        std::thread::sleep(Duration::from_millis(10));
        self.hear();
    }

    /// Films until then, and no program sees it.
    fn films_unseen(&mut self, programs: &TestPrograms, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + PATIENCE;
        while !done(self) {
            assert!(Instant::now() < end, "waited for {what}");
            self.film(90);
            assert!(is_dark(programs), "a program saw the camera");
        }
    }
}

/// For a test that is about a short time: again, as long as this computer was
/// too slow for it. `test` says whether it was quick enough.
fn in_time(mut test: impl FnMut() -> bool) {
    assert!((0..20).any(|_| test()), "this computer is too slow");
}

fn started() -> (Camera, TestPrograms) {
    let programs = TestPrograms::default();
    let theirs = programs.clone();
    let camera = Camera::start(true, move |on| Ok(on.then(|| theirs.clone()))).unwrap();
    (camera, programs)
}

fn takes(programs: &TestPrograms, size: Option<usize>) {
    lock(&programs.0).takes = size.map(|size| (vec!["Call"], size));
}

/// These take pictures, all the same ones.
fn share(programs: &TestPrograms, names: &[&'static str]) {
    lock(&programs.0).takes = Some((names.to_vec(), 1));
}

/// Takes the camera, but not long enough for a question. False if it was too
/// long, as this computer is busy.
fn tries(programs: &TestPrograms) -> bool {
    let start = Instant::now();
    takes(programs, Some(1));
    std::thread::sleep(ASK_AFTER / 2);
    takes(programs, None);
    start.elapsed() < ASK_AFTER
}

fn says(programs: &TestPrograms) -> Option<&'static str> {
    lock(&programs.0).words
}

fn is_dark(programs: &TestPrograms) -> bool {
    lock(&programs.0).light.is_none()
}

#[test]
fn a_program_gets_the_camera_only_after_a_yes() {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPad");
    device.until("no wish at first", |_| {
        camera.shown().status == Status::Idle
    });

    takes(&programs, Some(1));
    device.until("the wish", |device| device.wanted.height == 720);
    assert_eq!(device.wanted.program.as_deref(), Some("Call"));
    device.shows(Status::Asking);
    device.until("the words", |_| says(&programs) == Some(ASKING));

    // Pictures without a yes are nothing.
    let mut early = TestCamera::new((640, 480), 1);
    for (kind, piece) in early.next(90) {
        camera.heard(device.number, kind, &piece);
    }
    device.says(Doing::Asking);
    device.starts(2);
    device.until("the yes", |_| {
        matches!(camera.shown().status, Status::On { .. })
    });
    assert!(is_dark(&programs));
    device.is_seen(&programs, 90);
    device.is_seen(&programs, 170);

    // Stopped on the device: the still picture, at once.
    device.films = None;
    device.says(Doing::Off);
    device.until("the still picture", |_| is_dark(&programs));
    device.shows(Status::Off);
    device.until("the words", |_| says(&programs) == Some(OFF));
    device.starts(3);
    device.is_seen(&programs, 120);

    // The call ends.
    takes(&programs, None);
    device.until("the end", |device| device.wanted.wish == 0);
    device.shows(Status::Idle);
    assert!(is_dark(&programs));
}

#[test]
fn stop_and_a_lost_connection_end_the_picture() {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPhone");
    takes(&programs, Some(2));
    device.until("the wish", |device| device.wanted.wish > 0);
    device.starts(1);
    device.is_seen(&programs, 90);

    camera.stop();
    device.until("the stop", |device| device.wanted.wish == 0);
    assert!(is_dark(&programs));
    device.shows(Status::Off);

    camera.ask_again();
    device.until("the new wish", |device| device.wanted.wish > 0);
    device.starts(2);
    device.is_seen(&programs, 150);

    camera.left(device.number);
    device.until("the still picture", |_| is_dark(&programs));
    device.shows(Status::NoDevice);
    device.until("the words", |_| says(&programs) == Some(NOBODY_THERE));

    let answered = device.wanted.wish;
    let mut again = TestDevice::connect(&camera, "iPhone");
    again.until("the question again", |device| device.wanted.wish > 0);
    assert_ne!(again.wanted.wish, answered);
    again.shows(Status::Asking);
}

/// The private connection begins a new session by itself after half a day.
#[test]
fn a_new_session_of_the_same_device_goes_on_with_the_camera() {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPad");
    takes(&programs, Some(1));
    device.until("the wish", |device| device.wanted.wish > 0);
    device.starts(1);
    device.is_seen(&programs, 90);

    let answered = std::mem::take(&mut device.wanted).wish;
    device.has_a_new_session("iPad");
    device.until("the wish", |device| device.wanted.wish > 0);
    assert_eq!(device.wanted.wish, answered, "asked anew");
    assert!(!is_dark(&programs));
    device.is_seen(&programs, 170);
}

/// While this PC is busy with one picture, `waiting` more come, and `then`
/// happens. Gives how many of those were shown, and the longest any of them can
/// have waited.
fn shown_after_a_busy_moment(waiting: u8, then: impl FnOnce(&Camera)) -> (usize, Duration) {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPad");
    takes(&programs, Some(1));
    device.until("the wish", |device| device.wanted.wish > 0);
    device.starts(1);
    device.is_seen(&programs, 90);

    let busy = programs.1.clone();
    let busy = lock(&busy);
    let is_busy = || {
        let seen = lock(&programs.0);
        seen.pictures > seen.done
    };
    let since = Instant::now();
    while !is_busy() {
        assert!(since.elapsed() < PATIENCE, "no picture came");
        device.film(90);
    }
    let before = lock(&programs.0).pictures;
    let films = device.films.as_mut().unwrap();
    let pictures: Vec<_> = (0..waiting).map(|n| films.next(100 + n)).collect();
    for (kind, piece) in pictures.iter().flatten() {
        camera.heard(device.number, *kind, piece);
    }
    then(&camera);
    drop(busy);

    device.until("the last of them", |_| lock(&camera.pieces).is_empty());
    let waited = since.elapsed();
    camera.stop();
    device.until("the stop", |device| device.wanted.wish == 0);
    assert!(is_dark(&programs));
    let shown = lock(&programs.0).pictures - before;
    camera.ask_again();
    device.until("the next wish", |device| device.wanted.wish > 0);
    device.starts(2);
    device.is_seen(&programs, 90);
    (shown, waited)
}

#[test]
fn stop_passes_the_pictures_that_wait() {
    assert_eq!(shown_after_a_busy_moment(3, Camera::stop).0, 0);
}

/// A slow PC leaves pictures out instead of showing all of them late.
#[test]
fn late_pictures_are_left_out() {
    let (shown, waited) = shown_after_a_busy_moment(8, |_| std::thread::sleep(OVERDUE));
    assert!(shown < 8, "{shown}");
    // On a PC busier than that it begins anew.
    assert!(shown > 0 || waited >= TOO_FAR_BEHIND, "{waited:?}");
}

#[test]
fn far_behind_it_begins_anew() {
    let (shown, _) = shown_after_a_busy_moment(8, |_| std::thread::sleep(TOO_FAR_BEHIND));
    assert_eq!(shown, 0);
}

/// One message may get lost.
#[test]
fn stop_is_told_more_than_once() {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPad");
    takes(&programs, Some(1));
    in_time(|| {
        camera.ask_again();
        device.until("the wish", |device| device.wanted.wish > 0);
        device.says(Doing::On);
        camera.stop();
        let mut told = Vec::new();
        while told.len() < 3 {
            let (kind, body) = device.inbox.recv_timeout(PATIENCE).unwrap();
            if kind == WANTED {
                device.wanted = Wanted::read(&body).unwrap();
                told.extend((device.wanted.wish == 0).then(Instant::now));
            }
        }
        told[2] - told[0] < TELL_EVERY * 2
    });
}

/// Then the camera is off, and both sides say why.
#[test]
fn a_camera_that_gives_no_picture_is_turned_off() {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPad");
    takes(&programs, Some(1));
    device.until("the wish", |device| device.wanted.wish > 0);
    device.starts(1);
    device.until("the end", |device| device.wanted.wish == 0);
    let name = "iPad".into();
    device.shows(Status::NoPicture { device: name });

    camera.ask_again();
    device.until("the question again", |device| device.wanted.wish > 0);
    device.starts(2);
    device.is_seen(&programs, 90);
}

/// Collects what the camera's service logs. Give it to the thread of the
/// service.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        lock(&self.0).extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    /// The service, whose log this is from its first line on.
    fn of_a_camera(&self) -> (Camera, TestPrograms) {
        let programs = TestPrograms::default();
        let (theirs, log) = (programs.clone(), self.clone());
        let camera = Camera::start(true, move |on| {
            let log = log.clone();
            let lines = tracing_subscriber::fmt().with_ansi(false);
            // For as long as the service's thread runs.
            std::mem::forget(tracing::subscriber::set_default(
                lines.with_writer(move || log.clone()).finish(),
            ));
            Ok(on.then(|| theirs.clone()))
        });
        (camera.unwrap(), programs)
    }

    fn line(&self, words: &str) -> String {
        let end = Instant::now() + PATIENCE;
        loop {
            let text = String::from_utf8_lossy(&lock(&self.0)).into_owned();
            if let Some(line) = text.lines().find(|line| line.contains(words)) {
                return line.to_owned();
            }
            assert!(Instant::now() < end, "never logged {words:?}: {text}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The number of this field.
fn field(line: &str, name: &str) -> u64 {
    let start = line.split_once(&format!(" {name}=")).expect(line).1;
    let end = start.find(' ').unwrap_or(start.len());
    start[..end].parse().expect(line)
}

/// The log tells pictures that stopped from those that never came, and names
/// nobody.
#[test]
fn the_log_says_how_far_the_pictures_came() {
    for stops_after_some in [true, false] {
        let log = Log::default();
        let (camera, programs) = log.of_a_camera();
        camera.is_with_only_deck(stops_after_some);
        let mut device = TestDevice::connect(&camera, "Sam's iPad");
        takes(&programs, Some(1));
        device.until("the wish", |device| device.wanted.wish > 0);
        device.starts(7);
        if stops_after_some {
            device.is_seen(&programs, 90);
            // The device noticed it itself.
            device.says(Doing::NoPicture);
        }
        let line = log.line("The camera gave no picture, so it is off");
        for (name, there) in [
            ("pieces", true),
            ("complete", true),
            ("decoded", true),
            ("failed", false),
        ] {
            assert_eq!(
                field(&line, name) > 0,
                there && stops_after_some,
                "{name}: {line}"
            );
        }
        assert_eq!(field(&line, "epoch"), 7, "{line}");
        assert_eq!(
            field(&line, "width"),
            if stops_after_some { 640 } else { 0 },
            "{line}"
        );
        assert!(
            line.contains(&format!("only_deck={stops_after_some}")),
            "{line}"
        );
        for name in ["Sam", "iPad", "Call"] {
            assert!(!line.contains(name), "{line}");
        }
    }
}

/// This app stands still for as long as no picture may be missing. Gives the
/// device, whose pictures wait here if it `sends_on`.
fn stands_still(sends_on: bool) -> (TestDevice, TestPrograms) {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPad");
    takes(&programs, Some(1));
    device.until("the wish", |device| device.wanted.wish > 0);
    device.starts(1);
    device.is_seen(&programs, 90);

    let busy = programs.1.clone();
    let busy = lock(&busy);
    let end = Instant::now() + NO_PICTURE_FOR + LOOK_EVERY;
    while Instant::now() < end {
        let is_busy = {
            let seen = lock(&programs.0);
            seen.pictures > seen.done
        };
        if sends_on || !is_busy {
            device.film(90);
        } else {
            std::thread::sleep(PICTURE_TIME);
        }
    }
    drop(busy);
    (device, programs)
}

#[test]
fn the_camera_stays_on_when_this_app_stood_still() {
    let (mut device, programs) = stands_still(true);
    let wish = device.wanted.wish;
    device.is_seen(&programs, 170);
    device.hear();
    assert_eq!(device.wanted.wish, wish);
}

#[test]
fn without_a_picture_it_is_turned_off_all_the_same() {
    let (mut device, _programs) = stands_still(false);
    device.until("the end", |device| device.wanted.wish == 0);
    let name = "iPad".into();
    device.shows(Status::NoPicture { device: name });
}

/// How long Stop takes on a PC that needs 45 ms more for each picture.
#[test]
#[ignore = "measures; cargo test -p eternal-host --lib camera::tests::measure -- --ignored --nocapture"]
fn measure_stop() {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPad");
    takes(&programs, Some(0));
    let mut films = TestCamera::new((1920, 1080), 1);
    let pictures: Vec<_> = (1..=60).map(|n| films.next(light_of(n))).collect();
    lock(&programs.0).needs = Duration::from_millis(45);
    let mut times = Vec::new();
    for round in 0..15 {
        device.until("the wish", |device| device.wanted.wish > 0);
        device.says(Doing::On);
        // The person films for two seconds, and stops somewhere in between.
        let start = Instant::now();
        for (number, pieces) in (0..).zip(&pictures) {
            for (kind, piece) in pieces {
                camera.heard(device.number, *kind, piece);
            }
            while start.elapsed() < PICTURE_TIME * number + Duration::from_millis(round) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        while device.inbox.try_recv().is_ok() {}
        let stopped = Instant::now();
        camera.stop();
        loop {
            let (kind, body) = device.inbox.recv_timeout(PATIENCE).unwrap();
            if kind == WANTED && Wanted::read(&body).unwrap().wish == 0 {
                break;
            }
        }
        times.push(stopped.elapsed());
        assert!(is_dark(&programs));
        camera.ask_again();
    }
    times.sort();
    println!(
        "Stop took {times:?}; {} pictures were shown",
        lock(&programs.0).pictures
    );
}

#[test]
fn a_program_that_lets_go_for_a_moment_keeps_the_camera() {
    in_time(|| {
        let (camera, programs) = started();
        let mut device = TestDevice::connect(&camera, "iPad");
        takes(&programs, Some(2));
        device.until("the wish", |device| device.wanted.wish > 0);
        let wish = device.wanted.wish;
        device.starts(1);
        device.is_seen(&programs, 90);

        // Shorter than `LET_GO_AFTER`, longer than several looks.
        let start = Instant::now();
        takes(&programs, None);
        std::thread::sleep(LOOK_EVERY * 4);
        takes(&programs, Some(1));
        if start.elapsed() >= LET_GO_AFTER / 2 {
            return false;
        }
        device.until("the other size", |device| device.wanted.height == 720);
        assert_eq!(device.wanted.wish, wish);
        device.is_seen(&programs, 170);
        true
    });
}

/// Another program is another question, also right after the first one, and
/// sees nothing until its own yes.
#[test]
fn the_yes_is_for_one_program() {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPad");
    takes(&programs, Some(1));
    device.until("the wish", |device| device.wanted.wish > 0);
    let wish = device.wanted.wish;
    device.starts(1);
    device.is_seen(&programs, 90);

    share(&programs, &["Another"]);
    device.until("the end of the picture", |_| is_dark(&programs));
    let end = Instant::now() + PATIENCE;
    // On a busy computer the first wish may end before the next one comes.
    while [0, wish].contains(&device.wanted.wish) {
        assert!(Instant::now() < end, "nobody asked");
        for (kind, piece) in device.films.as_mut().unwrap().next(90) {
            camera.heard(device.number, kind, &piece);
        }
        std::thread::sleep(Duration::from_millis(5));
        assert!(is_dark(&programs), "it saw the other one's camera");
        device.hear();
    }
    assert_eq!(device.wanted.program.as_deref(), Some("Another"));
    device.shows(Status::Asking);
    assert_eq!(camera.shown().program.unwrap().id, "Another");
    device.starts(2);
    device.is_seen(&programs, 150);
}

/// One that joins the first one's call: from then on nobody sees the camera,
/// which runs on, until the person said yes to it or it is gone.
#[test]
fn a_program_that_joins_sees_nothing_without_its_own_yes() {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPad");
    takes(&programs, Some(1));
    device.until("the wish", |device| device.wanted.wish > 0);
    device.starts(1);
    device.is_seen(&programs, 90);

    for (light, may_see) in [(120, false), (150, true)] {
        share(&programs, &["Call", "Another"]);
        device.until("the end of the picture", |_| is_dark(&programs));
        device.films_unseen(&programs, "the question", |device| {
            device.wanted.other.is_some()
        });
        let other = device.wanted.other.clone().unwrap();
        assert_eq!(other.program.as_deref(), Some("Another"));
        device.until("the question in the window", |_| {
            let other = camera.shown().other;
            other.is_some_and(|other| other.program.id == "Another")
        });
        device.films_unseen(&programs, "the words", |_| {
            says(&programs) == Some(OTHER_ASKS)
        });
        device.other = Some((other.question, may_see));
        device.says(Doing::On);
        if !may_see {
            device.films_unseen(&programs, "the words", |device| {
                let other = device.wanted.other.as_ref();
                says(&programs) == Some(OTHER_STAYS) && other.is_some_and(|other| other.is_refused)
            });
            takes(&programs, Some(1));
        }
        // Without another yes to the first one.
        device.is_seen(&programs, light);
        assert!(matches!(camera.shown().status, Status::On { .. }));
        let end = Instant::now() + PATIENCE;
        while !may_see && camera.shown().other.is_some() {
            assert!(Instant::now() < end, "it never counts as gone");
            device.film(90);
        }
    }
    assert_eq!(camera.shown().other, None);
}

/// Two real PipeWire clients, the production approval service and an
/// encoded camera stream. The client test never calls LinuxCamera::show.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "scripts/test-linux-media.sh provides a private PipeWire graph"]
fn pipewire_readers_need_individual_approval_and_stop_together() {
    use super::linux::tests::Viewer;

    assert_eq!(std::env::var("ETERNAL_TEST_AUDIO").as_deref(), Ok("null"));
    let camera = Camera::on_linux(true).unwrap();
    let mut device = TestDevice::connect(&camera, "iPad");
    let mut first = Viewer::service();
    // The one-second question delay and the three-second grace after a
    // viewer leaves can both fill the reader's queue. Keep checking every
    // frame while waiting for the approval service to change state.
    let mut waiting = 0;
    device.until("the first viewer", |d| {
        waiting += first.check_light(None).0;
        d.wanted.height == 480 && d.wanted.wish > 0
    });
    assert_eq!(device.wanted.program.as_deref(), Some("Call Studio"));
    device.shows(Status::Asking);
    waiting += first.check_light(None).0;
    assert!(waiting > 0, "no frames before the answer");
    device.starts(1);
    let deadline = Instant::now() + PATIENCE;
    while first.check_light(Some(90)).1 == 0 {
        assert!(Instant::now() < deadline, "approved reader got no picture");
        device.film(90);
    }

    // The first joiner is denied and closes. The next one gets a fresh
    // question. Neither may receive even the very first viewer's old frame.
    for allow in [false, true] {
        let mut other = Viewer::service();
        let mut black = 0;
        let deadline = Instant::now() + PATIENCE;
        while device.wanted.other.is_none() {
            assert!(Instant::now() < deadline, "no question for new reader");
            device.film(90);
            first.check_light(Some(90));
            black += other.check_light(None).0;
        }
        // The same app name on a separate reader still triggers a question.
        let joiner = device.wanted.other.as_ref().unwrap();
        assert_eq!(joiner.program.as_deref(), Some("Call Studio"));
        let question = joiner.question;
        assert!(black > 0, "new reader never received a waiting frame");
        first.check_light(Some(90));
        for _ in 0..12 {
            device.film(90);
            first.check_light(None);
            other.check_light(None);
        }
        device.other = Some((question, allow));
        device.says(Doing::On);
        if !allow {
            device.until("the refusal", |d| {
                d.wanted.other.as_ref().is_some_and(|o| o.is_refused)
            });
            for _ in 0..12 {
                device.film(90);
                first.check_light(None);
                other.check_light(None);
            }
            drop(other);
            device.until("the denied reader to leave", |d| {
                first.check_light(Some(90));
                d.wanted.other.is_none()
            });
            while first.check_light(Some(90)).1 == 0 {
                assert!(Instant::now() < deadline, "first reader did not resume");
                device.film(90);
            }
            continue;
        }
        let (mut a, mut b) = (false, false);
        while !a || !b {
            assert!(
                Instant::now() < deadline,
                "the two approvals did not take effect"
            );
            device.film(150);
            a |= first.check_light(Some(150)).1 > 0;
            b |= other.check_light(Some(150)).1 > 0;
        }
        camera.stop();
        device.until("stop", |d| d.wanted.wish == 0);
        device.shows(Status::Off);
        for client in [&mut first, &mut other] {
            while client.check_light(Some(150)).0 == 0 {
                assert!(Instant::now() < deadline, "the picture stayed after Stop");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        for _ in 0..12 {
            device.film(200);
            first.check_light(None);
            other.check_light(None);
        }
    }
    drop(first);
    camera.switch(false);
    Viewer::removed();
}

/// One that only looks at the cameras during a call interrupts nobody with a
/// question.
#[test]
fn a_program_that_joins_for_a_moment_is_not_asked_about() {
    in_time(|| {
        let (camera, programs) = started();
        let mut device = TestDevice::connect(&camera, "iPad");
        takes(&programs, Some(1));
        device.until("the wish", |device| device.wanted.wish > 0);
        device.starts(1);
        device.is_seen(&programs, 90);

        let start = Instant::now();
        share(&programs, &["Call", "Another"]);
        while start.elapsed() < ASK_AFTER / 2 {
            device.film(90);
        }
        takes(&programs, Some(1));
        if start.elapsed() >= ASK_AFTER {
            return false;
        }
        let end = Instant::now() + LOOK_EVERY * 4;
        while Instant::now() < end {
            device.film(90);
        }
        assert_eq!(device.wanted.other, None);
        device.is_seen(&programs, 150);
        true
    });
}

/// Short looks are no wish, however close they are.
#[test]
fn short_looks_do_not_add_up_to_a_question() {
    in_time(|| {
        let (camera, programs) = started();
        let mut device = TestDevice::connect(&camera, "iPad");
        for _ in 0..4 {
            if !tries(&programs) {
                return false;
            }
            std::thread::sleep(STEADY + LOOK_EVERY);
        }
        device.hear();
        assert_eq!(device.wanted.wish, 0);
        true
    });
}

/// Another device isn't left out because the first one's camera was switched
/// off, and with no other the picture says so.
#[test]
fn switched_off_in_a_call_the_other_device_is_asked() {
    let (camera, programs) = started();
    let mut first = TestDevice::connect(&camera, "iPad");
    let mut second = TestDevice::connect(&camera, "iPhone");
    takes(&programs, Some(1));
    first.until("the wish", |device| device.wanted.wish > 0);
    first.starts(1);
    first.is_seen(&programs, 90);
    second.until("that it isn't asked", |device| device.wanted.wish == 0);

    first.films = None;
    first.says(Doing::SwitchedOff);
    second.until("the question", |device| device.wanted.wish > 0);
    assert!(is_dark(&programs));
    first.until("the new wish", |device| device.wanted == second.wanted);
    first.says(Doing::SwitchedOff);
    camera.left(second.number);
    first.until("the words", |_| says(&programs) == Some(SWITCHED_OFF));
}

/// Nothing is written over the camera.
#[test]
fn a_running_camera_has_no_words() {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPad");
    takes(&programs, Some(1));
    // The words come after the wish.
    device.until("the words", |device| {
        device.wanted.wish > 0 && says(&programs) == Some(ASKING)
    });
    device.starts(1);
    device.is_seen(&programs, 90);
    // The next picture would hide them at once.
    let said = lock(&programs.0).said;
    let end = Instant::now() + LOOK_EVERY * 5;
    while Instant::now() < end {
        device.film(90);
        assert!(!is_dark(&programs));
    }
    assert_eq!(lock(&programs.0).said, said);
}

/// Settings pages and the like open every camera for a moment.
#[test]
fn a_program_that_only_tries_the_camera_asks_nobody() {
    in_time(|| {
        let (camera, programs) = started();
        let mut device = TestDevice::connect(&camera, "iPad");
        for _ in 0..3 {
            if !tries(&programs) {
                return false;
            }
            std::thread::sleep(LOOK_EVERY * 4);
            device.hear();
            assert_eq!(device.wanted.wish, 0);
            assert_eq!(camera.shown().status, Status::Idle);
        }
        true
    });
}

#[test]
fn switched_off_nobody_has_the_camera() {
    let (camera, programs) = started();
    let mut device = TestDevice::connect(&camera, "iPad");
    takes(&programs, Some(1));
    device.until("the wish", |device| device.wanted.wish > 0);
    device.starts(1);
    device.is_seen(&programs, 90);
    camera.switch(false);
    device.until("the end", |device| device.wanted.wish == 0);
    device.until("the still picture", |_| is_dark(&programs));
    device.shows(Status::Idle);
    camera.switch(true);
    device.until("the question again", |device| device.wanted.wish > 0);
    device.shows(Status::Asking);
}

/// The switch as it was left. The camera of the last run may still be in the
/// programs' lists, so that it has to be taken out.
#[test]
fn started_while_switched_off_nobody_has_the_camera() {
    let programs = TestPrograms::default();
    let (theirs, made) = (programs.clone(), Arc::new(Mutex::new(Vec::new())));
    let log = made.clone();
    let settings = SettingsFile {
        camera_for_calls: false,
        ..SettingsFile::default()
    };
    let camera = Camera::as_left(&settings, move |on| {
        lock(&log).push(on);
        Ok(on.then(|| theirs.clone()))
    })
    .unwrap();
    let mut device = TestDevice::connect(&camera, "iPad");
    takes(&programs, Some(1));
    device.until("the camera's end", |_| *lock(&made) == [false]);
    std::thread::sleep(ASK_AFTER + LOOK_EVERY * 2);
    device.hear();
    assert_eq!(device.wanted.wish, 0);
    camera.switch(true);
    device.until("the wish", |device| device.wanted.wish > 0);
    assert_eq!(*lock(&made), [false, true]);
}

#[test]
fn a_pc_without_the_camera_asks_nobody() {
    let camera = Camera::start(true, |_| Err::<Option<TestPrograms>, _>(Problem::NotHere)).unwrap();
    let mut device = TestDevice::connect(&camera, "iPad");
    device.until("the reason", |_| {
        camera.shown().problem == Some(Problem::NotHere)
    });
    assert_eq!(device.wanted.wish, 0);
}
