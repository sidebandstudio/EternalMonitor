//! The host's side of the iPad's USB multiplexer: a small TCP in USB packets.
//!
//! Every packet is `protocol u32, length u32` and, once the device has agreed
//! to version 2, `0xfeedface, tx u16, rx u16`, all big-endian. After a setup
//! packet of one byte the host opens ports with TCP headers, without a
//! checksum and with windows in units of 256 bytes.
//!
//! Two threads per iPad: one reads, one writes. Nothing else ever waits for
//! the cable, so a slow one never holds up a stream over Wi-Fi.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tracing::{debug, info, warn};

use crate::transport::usbmuxd::APP_PORT;

/// The two bulk pipes of the interface the multiplexer is behind.
pub trait Pipe: Send + Sync + 'static {
    /// One transfer from the device; 0 for an empty one.
    fn read(&self, buf: &mut [u8]) -> io::Result<usize>;
    /// Puts one write on its way to the device; an empty one ends a transfer.
    /// [`Pipe::written`] comes before the next.
    fn write(&self, bytes: Vec<u8>) -> io::Result<()>;
    /// Waits until the last write is on the cable.
    fn written(&self) -> io::Result<()>;
    /// The size of the USB packets a write is cut into.
    fn packet(&self) -> usize;
    /// Ends the reads and writes that wait, now and from now on. May take its
    /// time, or never come back.
    fn close(&self);
}

pub const VERSION: u32 = 0;
pub const CONTROL: u32 = 1;
pub const SETUP: u32 = 2;
pub const TCP: u32 = 6;
pub const MAGIC: u32 = 0xfeed_face;
pub const FIN: u8 = 0x01;
pub const SYN: u8 = 0x02;
pub const RST: u8 = 0x04;
pub const ACK: u8 = 0x10;

/// The largest packet the device takes, and what is left for data in it.
const MAX_PACKET: usize = 3 * 16384;
const MAX_DATA: usize = MAX_PACKET - 16 - 20;
/// What the device may send before the app here has read it.
const WINDOW: usize = 128 * 1024;
/// What waits for the writer. As small as the send buffer of the other
/// tunnels: more would hide a stalled app and turn into latency before the
/// link's frame limit can act.
const PENDING: usize = 32 * 1024;
/// What is held of a stream at most. A device that sends so far beyond the
/// window it was told keeps no other rule either.
const HOLDS: usize = 2 * WINDOW;

/// The device owes an answer for that long: it is asked once more, with a
/// call.
const ASKS: Duration = Duration::from_secs(3);
/// It didn't answer that call either: it hears nothing any more.
const ANSWERS_CALL: Duration = Duration::from_secs(2);
/// How long the end of the streams may take to go out before the cable is
/// let go.
const GOODBYE: Duration = Duration::from_millis(500);

/// The device said nothing at all when it was asked for its version. Only
/// this means that it is locked: Windows has errors of the same kind for
/// other things.
#[derive(Debug)]
struct Silent;

impl std::fmt::Display for Silent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the device doesn't answer")
    }
}

impl std::error::Error for Silent {}

/// Whether [`Mux::start`] failed because the device said nothing.
pub fn is_silent(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|error| error.is::<Silent>())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tcp {
    pub from: u16,
    pub to: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    /// In bytes; on the wire in units of 256.
    pub window: u32,
}

pub fn packet(v2: Option<(u16, u16)>, protocol: u32, tcp: Option<Tcp>, data: &[u8]) -> Vec<u8> {
    let length = if v2.is_some() { 16 } else { 8 } + tcp.map_or(0, |_| 20) + data.len();
    let mut out = Vec::with_capacity(length);
    out.extend(protocol.to_be_bytes());
    out.extend((length as u32).to_be_bytes());
    if let Some((tx, rx)) = v2 {
        out.extend(MAGIC.to_be_bytes());
        out.extend(tx.to_be_bytes());
        out.extend(rx.to_be_bytes());
    }
    if let Some(tcp) = tcp {
        out.extend(tcp.from.to_be_bytes());
        out.extend(tcp.to.to_be_bytes());
        out.extend(tcp.seq.to_be_bytes());
        out.extend(tcp.ack.to_be_bytes());
        out.extend([5 << 4, tcp.flags]);
        out.extend(((tcp.window >> 8).min(0xffff) as u16).to_be_bytes());
        out.extend([0; 4]);
    }
    out.extend(data);
    out
}

/// What the host's version packet and the device's answer carry.
pub fn version(major: u32) -> Vec<u8> {
    [major, 0, 0].iter().flat_map(|n| n.to_be_bytes()).collect()
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes(b[at..at + 2].try_into().unwrap())
}

/// Cuts what the device sends into packets, however it or Windows cut it
/// into transfers.
#[derive(Default)]
pub struct Splitter {
    held: Vec<u8>,
}

impl Splitter {
    pub fn push(&mut self, bytes: &[u8]) {
        self.held.extend(bytes);
    }

    /// The next whole packet, if there is one.
    pub fn cut(&mut self) -> io::Result<Option<Vec<u8>>> {
        if self.held.len() < 8 {
            return Ok(None);
        }
        let (protocol, length) = (be32(&self.held, 0), be32(&self.held, 4) as usize);
        if ![VERSION, CONTROL, SETUP, TCP].contains(&protocol) || !(8..=1 << 20).contains(&length) {
            return Err(io::Error::other(format!(
                "not a packet: protocol {protocol}, length {length}"
            )));
        }
        if self.held.len() < length {
            return Ok(None);
        }
        let rest = self.held.split_off(length);
        Ok(Some(std::mem::replace(&mut self.held, rest)))
    }
}

/// A TCP packet of version 2: its header, and where its data starts.
pub fn read_tcp(p: &[u8]) -> io::Result<(Tcp, usize)> {
    if p.len() < 36 {
        return Err(io::Error::other("short TCP packet"));
    }
    let data = 16 + usize::from(p[28] >> 4) * 4;
    if !(36..=p.len()).contains(&data) {
        return Err(io::Error::other("bad TCP header length"));
    }
    let tcp = Tcp {
        from: be16(p, 16),
        to: be16(p, 18),
        seq: be32(p, 20),
        ack: be32(p, 24),
        flags: p[29],
        window: u32::from(be16(p, 30)) << 8,
    };
    Ok((tcp, data))
}

/// One iPad's cable. Closing it ends every stream over it.
pub struct Mux {
    shared: Arc<Shared>,
    /// Until it is closed.
    held: Mutex<Option<Held>>,
}

/// Nothing else has the pipe, so it is gone once these are.
struct Held {
    pipe: Arc<dyn Pipe>,
    threads: Vec<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    /// The writer has something to do.
    work: Condvar,
    /// The device has answered the version packet, or the cable is dead.
    answered: Condvar,
}

#[derive(Default)]
struct State {
    /// The version the device speaks, once it has said so.
    version: Option<u32>,
    /// The version packet, then the setup packet.
    first: VecDeque<Vec<u8>>,
    tx: u16,
    rx: u16,
    ports: HashMap<u16, Port>,
    last_port: u16,
    /// The device owes an answer, and has taken nothing more since.
    owes: Option<Instant>,
    /// It took something of what was on its way.
    took: bool,
    /// When it was asked once more, and whether it has answered that.
    asked: Option<Instant>,
    called_back: bool,
    /// When it began to say other things instead, and last did.
    speaks: Option<(Instant, Instant)>,
    /// It says nothing at all, and nobody knows why.
    silent: bool,
    /// How often in a row it answered that, but not what it owes.
    evaded: u32,
    /// It has answered a call, whatever the answer was.
    answers: bool,
    /// The streams end, and then the cable.
    leaving: bool,
    /// Why nothing goes over this cable any more, once nothing does.
    dead: Option<(io::ErrorKind, String)>,
}

/// One stream to a port on the device.
struct Port {
    to: u16,
    open: bool,
    closed: Option<(io::ErrorKind, String)>,
    /// To be sent: the request to open, an acknowledgement, the end.
    syn: bool,
    ack_due: bool,
    rst: bool,
    /// Nobody here holds the stream any more: it goes once its end is sent.
    dropped: bool,
    seq: u32,
    acked: u32,
    window: u32,
    heard: u32,
    inbox: VecDeque<u8>,
    outbox: VecDeque<u8>,
    /// The window the device was told last.
    told: usize,
    /// The task that opens the port or reads, and the one that writes.
    reader: Option<Waker>,
    writer: Option<Waker>,
}

impl Port {
    fn new(to: u16) -> Self {
        Self {
            to,
            open: false,
            closed: None,
            syn: true,
            ack_due: false,
            rst: false,
            dropped: false,
            seq: 0,
            acked: 0,
            window: 0,
            heard: 0,
            inbox: VecDeque::new(),
            outbox: VecDeque::new(),
            told: WINDOW,
            reader: None,
            writer: None,
        }
    }

    fn room(&self) -> usize {
        WINDOW.saturating_sub(self.inbox.len())
    }

    /// How much of what waits the device takes now.
    fn may_send(&self) -> usize {
        let flying = self.seq.wrapping_sub(self.acked);
        let room = self.window.saturating_sub(flying) as usize;
        room.min(self.outbox.len()).min(MAX_DATA)
    }

    fn close(&mut self, kind: io::ErrorKind, why: &str) {
        self.closed.get_or_insert_with(|| (kind, why.into()));
        self.outbox.clear();
        self.wake();
    }

    /// Nothing after this can be trusted.
    fn break_off(&mut self, why: &str) {
        self.close(io::ErrorKind::InvalidData, why);
        self.rst = true;
    }

    fn wake(&mut self) {
        for waker in [self.reader.take(), self.writer.take()]
            .into_iter()
            .flatten()
        {
            waker.wake();
        }
    }

    /// Something is on its way to the device and has no answer yet.
    fn is_owed(&self) -> bool {
        self.closed.is_none() && self.seq != self.acked
    }

    fn error(&self) -> Option<io::Error> {
        let (kind, why) = self.closed.as_ref()?;
        Some(io::Error::new(*kind, why.clone()))
    }
}

fn closed_here() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "closed here")
}

impl State {
    /// A new port here for a call to the device's port `to`.
    fn call(&mut self, port: Port) -> u16 {
        let mut from = self.last_port.wrapping_add(1).max(1);
        while self.ports.contains_key(&from) {
            from = from.wrapping_add(1).max(1);
        }
        self.last_port = from;
        self.ports.insert(from, port);
        from
    }

    /// Something came from the device. If it takes nothing and answers no call
    /// but goes on speaking, it is awake and hears nothing any more.
    fn alive(&mut self, now: Instant) {
        let owes = self.ports.values().any(Port::is_owed);
        let called_back = std::mem::take(&mut self.called_back);
        if std::mem::take(&mut self.took) || called_back || !owes {
            self.owes = owes.then_some(now);
            if self.asked.take().is_some() {
                self.evaded += u32::from(called_back);
                info!(owes, "The iPad was quiet and still answers");
            }
            (self.speaks, self.silent) = (None, false);
            return;
        }
        let Some(asked) = self.asked else {
            return;
        };
        let (since, _) = (self.speaks)
            .filter(|(_, last)| now.saturating_duration_since(*last) < ASKS)
            .unwrap_or((now, now));
        self.speaks = Some((since, now));
        if now.saturating_duration_since(since) >= ANSWERS_CALL {
            let why = format!(
                "the device speaks but hears nothing any more: asked {:.1} s ago, {} streams open",
                now.saturating_duration_since(asked).as_secs_f32(),
                self.open()
            );
            self.die(io::ErrorKind::TimedOut, &why);
        }
    }

    fn open(&self) -> usize {
        self.ports.values().filter(|port| port.open).count()
    }

    /// Asks a device once more that owes an answer. That goes to the device
    /// itself and not to the app, which may sleep on what it got. One that says
    /// nothing at all may only be locked or asleep, so it is kept.
    fn check(&mut self, now: Instant) {
        let Some(since) = self.owes.filter(|_| self.dead.is_none() && !self.leaving) else {
            return;
        };
        let quiet = now.saturating_duration_since(since);
        match self.asked {
            // Less and less often for an app that sleeps for long.
            None if quiet >= ASKS * (1 << self.evaded.min(6)) => {
                self.asked = Some(now);
                self.call(Port {
                    dropped: true,
                    ..Port::new(APP_PORT)
                });
            }
            Some(asked)
                if !self.silent
                    && self.speaks.is_none()
                    && now.saturating_duration_since(asked) >= ANSWERS_CALL =>
            {
                self.silent = true;
                warn!(
                    quiet_s = quiet.as_secs(),
                    streams = self.open(),
                    "The iPad says nothing at all: locked, asleep or gone deaf. It is kept"
                );
            }
            _ => {}
        }
    }

    /// The device is to hear of the end of every stream.
    fn leave(&mut self) {
        self.leaving = true;
        for port in self.ports.values_mut() {
            // One it never heard of needs no end.
            port.rst |= port.closed.is_none() && !std::mem::take(&mut port.syn);
            port.close(io::ErrorKind::ConnectionAborted, "closed here");
        }
    }

    fn die(&mut self, kind: io::ErrorKind, why: &str) {
        self.dead.get_or_insert_with(|| (kind, why.into()));
        for port in self.ports.values_mut() {
            port.close(kind, why);
        }
    }

    /// What goes out next, if anything does.
    fn next_packet(&mut self) -> Option<Vec<u8>> {
        if let Some(first) = self.first.pop_front() {
            return Some(first);
        }
        if self.version != Some(2) {
            return None;
        }
        let from = self.ports.iter().find_map(|(from, port)| {
            let due = port.syn || port.ack_due || port.rst || port.may_send() > 0;
            due.then_some(*from)
        })?;
        let port = self.ports.get_mut(&from)?;
        let flags = if port.syn {
            SYN
        } else if port.rst {
            RST
        } else {
            ACK
        };
        let data: Vec<u8> = match flags {
            ACK => port.outbox.drain(..port.may_send()).collect(),
            _ => Vec::new(),
        };
        port.told = port.room();
        let tcp = Tcp {
            from,
            to: port.to,
            seq: port.seq,
            ack: port.heard,
            flags,
            window: port.told as u32,
        };
        port.seq = port
            .seq
            .wrapping_add(data.len() as u32 + u32::from(flags == SYN));
        port.syn = false;
        port.ack_due = false;
        if port.is_owed() {
            self.owes.get_or_insert_with(Instant::now);
        }
        if !data.is_empty() {
            if let Some(writer) = port.writer.take() {
                writer.wake();
            }
        }
        if flags == RST {
            port.rst = false;
            if port.dropped {
                self.ports.remove(&from);
            }
        }
        let numbers = (self.tx, self.rx);
        self.tx = self.tx.wrapping_add(1);
        Some(packet(Some(numbers), TCP, Some(tcp), &data))
    }

    fn heard(&mut self, p: &[u8]) -> io::Result<()> {
        let (tcp, at) = read_tcp(p)?;
        let data = &p[at..];
        self.answers = true;
        let Some(port) = self.ports.get_mut(&tcp.to) else {
            return Ok(());
        };
        if port.dropped {
            // Nobody waits for it, and the answer was all that counted.
            self.called_back |= port.is_owed();
            port.acked = port.seq;
            if tcp.flags & RST != 0 {
                self.ports.remove(&tcp.to);
            } else {
                port.rst = true;
            }
            return Ok(());
        }
        if port.closed.is_some() {
            return Ok(());
        }
        port.window = tcp.window;
        let refused = tcp.flags & RST != 0;
        // The numbers go round, so only their distance counts.
        if !refused && tcp.ack.wrapping_sub(port.seq) as i32 > 0 {
            port.break_off("the device took what was never sent");
            return Ok(());
        }
        if tcp.ack.wrapping_sub(port.acked) as i32 > 0 {
            port.acked = tcp.ack;
            (self.took, self.evaded) = (true, 0);
        }
        if refused {
            let why = String::from_utf8_lossy(data);
            let why = why.trim_matches(['\0', '\n', ' ']);
            let kind = if port.open {
                io::ErrorKind::ConnectionReset
            } else {
                io::ErrorKind::ConnectionRefused
            };
            port.close(kind, &format!("closed by the device: {why}"));
        } else if tcp.flags & (SYN | ACK) == SYN | ACK && !port.open {
            port.open = true;
            port.heard = tcp.seq.wrapping_add(1);
            port.ack_due = true;
        } else {
            if !data.is_empty() {
                if tcp.seq != port.heard {
                    // USB loses nothing, so the two ends disagree about what
                    // was sent.
                    port.break_off("a packet is missing");
                    return Ok(());
                }
                if port.inbox.len() + data.len() > HOLDS {
                    port.break_off("the device sends more than there is room for");
                    return Ok(());
                }
                port.heard = port.heard.wrapping_add(data.len() as u32);
                port.inbox.extend(data);
                port.ack_due = true;
            }
            if tcp.flags & FIN != 0 {
                port.close(io::ErrorKind::UnexpectedEof, "ended by the device");
            }
        }
        port.wake();
        Ok(())
    }
}

impl Shared {
    fn die(&self, error: &io::Error) {
        self.state.lock().die(error.kind(), &error.to_string());
        self.answered.notify_all();
        self.work.notify_all();
    }

    fn write_all(&self, pipe: &dyn Pipe) -> io::Result<()> {
        loop {
            let packet = {
                let mut state = self.state.lock();
                loop {
                    if state.dead.is_some() {
                        return Ok(());
                    }
                    if let Some(packet) = state.next_packet() {
                        break packet;
                    }
                    if state.leaving {
                        drop(state);
                        pipe.written()?;
                        return Err(closed_here());
                    }
                    self.work.wait(&mut state);
                }
            };
            let full = packet.len().is_multiple_of(pipe.packet());
            // One write at a time: with several on their way the iPad soon
            // hears nothing more.
            pipe.written()?;
            pipe.write(packet)?;
            if full {
                // A full last packet doesn't end the transfer; an empty one
                // does.
                pipe.written()?;
                pipe.write(Vec::new())?;
            }
        }
    }

    fn read_all(&self, pipe: &dyn Pipe) -> io::Result<()> {
        let mut buf = vec![0; 64 * 1024];
        let mut splitter = Splitter::default();
        let mut agreed = false;
        loop {
            if self.state.lock().dead.is_some() {
                return Ok(());
            }
            let n = pipe.read(&mut buf)?;
            if !agreed {
                // Before the answer comes what an earlier owner of the cable
                // left behind.
                if n != 20 || be32(&buf, 0) != VERSION {
                    continue;
                }
                agreed = true;
                let mut state = self.state.lock();
                state.version = Some(be32(&buf, 8));
                state
                    .first
                    .push_back(packet(Some((0, 0xffff)), SETUP, None, &[7]));
                (state.tx, state.rx) = (1, 0xffff);
                drop(state);
                self.answered.notify_all();
                self.work.notify_one();
                continue;
            }
            splitter.push(&buf[..n]);
            while let Some(p) = splitter.cut()? {
                let protocol = be32(&p, 0);
                if protocol == CONTROL {
                    // 3 is an error, 5 a warning, 7 a remark.
                    let kind = p.get(16).copied().unwrap_or(0);
                    debug!(kind, "The device sent a note about the cable");
                }
                if p.len() < 16 {
                    continue;
                }
                let mut state = self.state.lock();
                state.rx = be16(&p, 12);
                if protocol == TCP {
                    state.heard(&p)?;
                }
                state.alive(Instant::now());
                drop(state);
                self.work.notify_one();
            }
        }
    }
}

impl Mux {
    /// Agrees on version 2 with the device. [`is_silent`] when it says nothing
    /// for as long as `patience`. After an error the pipe is gone.
    pub fn start(pipe: Arc<dyn Pipe>, patience: Duration) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            work: Condvar::new(),
            answered: Condvar::new(),
        });
        let hello = packet(None, VERSION, None, &version(2));
        shared.state.lock().first.push_back(hello);
        // From here on a failure ends both threads too.
        let mux = Self {
            shared: Arc::clone(&shared),
            held: Mutex::new(Some(Held {
                pipe,
                threads: Vec::new(),
            })),
        };
        mux.run("cable-read", Shared::read_all)?;
        mux.run("cable-write", Shared::write_all)?;
        let until = Instant::now() + patience;
        let mut state = shared.state.lock();
        while state.version.is_none() && state.dead.is_none() {
            if shared.answered.wait_until(&mut state, until).timed_out() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, Silent));
            }
        }
        if let Some((kind, why)) = &state.dead {
            return Err(io::Error::new(*kind, why.clone()));
        }
        match state.version {
            Some(2) => {}
            other => return Err(io::Error::other(format!("the device speaks {other:?}"))),
        }
        drop(state);
        Ok(mux)
    }

    /// Does `work` on a thread of its own, and the cable is dead after it.
    fn run(&self, name: &str, work: fn(&Shared, &dyn Pipe) -> io::Result<()>) -> io::Result<()> {
        let mut held = self.held.lock();
        let Some(held) = held.as_mut() else {
            return Err(closed_here());
        };
        let (shared, pipe) = (Arc::clone(&self.shared), Arc::clone(&held.pipe));
        let thread = std::thread::Builder::new().name(name.into());
        held.threads.push(thread.spawn(move || {
            if let Err(error) = work(&shared, &*pipe) {
                shared.die(&error);
            }
        })?);
        Ok(())
    }

    /// Opens a port on the device. `ConnectionRefused` when nothing listens.
    pub async fn connect(&self, to: u16) -> io::Result<MuxStream> {
        let stream = {
            let mut state = self.shared.state.lock();
            if let Some((kind, why)) = &state.dead {
                return Err(io::Error::new(*kind, why.clone()));
            }
            if state.leaving {
                return Err(closed_here());
            }
            MuxStream {
                shared: Arc::clone(&self.shared),
                from: state.call(Port::new(to)),
            }
        };
        self.shared.work.notify_one();
        std::future::poll_fn(|cx| {
            stream.with(|port| {
                if let Some(error) = port.error() {
                    return Poll::Ready(Err(error));
                }
                if port.open {
                    return Poll::Ready(Ok(()));
                }
                port.reader = Some(cx.waker().clone());
                Poll::Pending
            })
        })
        .await?;
        Ok(stream)
    }

    /// To be called now and then: ends a cable whose device hears nothing any
    /// more. That takes about five seconds, and only counts when something
    /// was asked of it.
    pub fn check(&self, now: Instant) {
        let mut state = self.shared.state.lock();
        state.check(now);
        drop(state);
        self.shared.work.notify_all();
    }

    /// Whether the device has ever answered a call.
    pub fn answers(&self) -> bool {
        self.shared.state.lock().answers
    }

    /// Whether the device owes an answer and says nothing at all.
    pub fn is_silent(&self) -> bool {
        self.shared.state.lock().silent
    }

    /// Tells the device that every stream ends and lets go of the cable. Once
    /// it comes back, nothing has the pipe any more. With a driver that
    /// doesn't answer it never does.
    pub fn close(&self) {
        let Some(held) = self.held.lock().take() else {
            return;
        };
        let mut state = self.shared.state.lock();
        state.leave();
        self.shared.work.notify_all();
        let until = Instant::now() + GOODBYE;
        while state.dead.is_none() {
            if (self.shared.answered.wait_until(&mut state, until)).timed_out() {
                break;
            }
        }
        drop(state);
        self.shared.die(&closed_here());
        held.pipe.close();
        for thread in held.threads {
            let _ = thread.join();
        }
    }

    /// Why nothing goes over it any more, once nothing does.
    pub fn dead(&self) -> Option<String> {
        let state = self.shared.state.lock();
        state.dead.as_ref().map(|(_, why)| why.clone())
    }
}

impl Drop for Mux {
    fn drop(&mut self) {
        self.close();
    }
}

/// An open port on the device.
pub struct MuxStream {
    shared: Arc<Shared>,
    from: u16,
}

impl MuxStream {
    fn with<T>(&self, act: impl FnOnce(&mut Port) -> T) -> T {
        let mut state = self.shared.state.lock();
        // Only the drop of this stream takes its port away.
        act(state.ports.get_mut(&self.from).expect("an open port"))
    }
}

impl AsyncRead for MuxStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let (result, reopened) = self.with(|port| {
            if port.inbox.is_empty() {
                let result = match port.error() {
                    None => {
                        port.reader = Some(cx.waker().clone());
                        Poll::Pending
                    }
                    Some(end) if end.kind() == io::ErrorKind::UnexpectedEof => Poll::Ready(Ok(())),
                    Some(error) => Poll::Ready(Err(error)),
                };
                return (result, false);
            }
            let (front, _) = port.inbox.as_slices();
            let n = front.len().min(buf.remaining());
            buf.put_slice(&front[..n]);
            port.inbox.drain(..n);
            // The device waits for room, and there is some again.
            let reopened =
                port.told < WINDOW / 4 && port.room() > WINDOW / 2 && port.closed.is_none();
            port.ack_due |= reopened;
            (Poll::Ready(Ok(())), reopened)
        });
        if reopened {
            self.shared.work.notify_one();
        }
        result
    }
}

impl AsyncWrite for MuxStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = self.with(|port| {
            if let Some((_, why)) = &port.closed {
                let error = io::Error::new(io::ErrorKind::BrokenPipe, why.clone());
                return Poll::Ready(Err(error));
            }
            let n = PENDING.saturating_sub(port.outbox.len()).min(data.len());
            if n == 0 && !data.is_empty() {
                port.writer = Some(cx.waker().clone());
                return Poll::Pending;
            }
            port.outbox.extend(&data[..n]);
            Poll::Ready(Ok(n))
        });
        self.shared.work.notify_one();
        result
    }

    /// Like a TCP socket's: what was written goes out by itself.
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    /// The device hears of the end when the stream is dropped.
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl Drop for MuxStream {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock();
        let dead = state.dead.is_some();
        let Some(port) = state.ports.get_mut(&self.from) else {
            return;
        };
        // The device never heard of it, or knows its end.
        if dead || port.syn || port.closed.is_some() && !port.rst {
            state.ports.remove(&self.from);
            return;
        }
        port.outbox.clear();
        port.rst = true;
        port.dropped = true;
        drop(state);
        self.shared.work.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: u16 = 1;

    /// A cable with one open stream, whose numbers start at `sent` and
    /// `heard`.
    fn one_stream(sent: u32, heard: u32) -> State {
        let mut state = State {
            version: Some(2),
            last_port: HERE,
            ..State::default()
        };
        let port = Port {
            open: true,
            syn: false,
            seq: sent,
            acked: sent,
            heard,
            window: 128 * 1024,
            ..Port::new(APP_PORT)
        };
        state.ports.insert(HERE, port);
        state
    }

    fn says(state: &mut State, tcp: Tcp, data: &[u8]) {
        state
            .heard(&packet(Some((0, 0)), TCP, Some(tcp), data))
            .unwrap();
    }

    /// What the app sends on the stream.
    fn from_app(seq: u32, ack: u32) -> Tcp {
        Tcp {
            from: APP_PORT,
            to: HERE,
            seq,
            ack,
            flags: ACK,
            window: 128 * 1024,
        }
    }

    fn goes_out(state: &mut State) -> Option<Tcp> {
        state.next_packet().map(|p| read_tcp(&p).unwrap().0)
    }

    fn why_closed(state: &State) -> String {
        let closed = state.ports[&HERE].closed.as_ref();
        closed.map(|(_, why)| why.clone()).unwrap_or_default()
    }

    /// Nothing else would move after a full window: the iPad waits for room
    /// and the app here for data.
    #[test]
    fn free_room_is_told_after_a_full_window() {
        let mut state = one_stream(1, 1);
        says(&mut state, from_app(1, 1), &vec![7; WINDOW]);
        assert_eq!(goes_out(&mut state).unwrap().window, 0);
        assert!(goes_out(&mut state).is_none());
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            work: Condvar::new(),
            answered: Condvar::new(),
        });
        let mut stream = MuxStream {
            shared: Arc::clone(&shared),
            from: HERE,
        };
        let mut cx = Context::from_waker(Waker::noop());
        let mut room = vec![0; WINDOW];
        let mut buf = ReadBuf::new(&mut room);
        while buf.filled().len() < WINDOW {
            assert!(Pin::new(&mut stream)
                .poll_read(&mut cx, &mut buf)
                .is_ready());
        }
        let told = goes_out(&mut shared.state.lock()).expect("the news of it");
        assert_eq!(told.window as usize, WINDOW);
        // The guard of the lock is gone before the stream is.
        drop(stream);
    }

    #[test]
    fn a_stream_ends_when_the_two_ends_disagree() {
        let mut state = one_stream(1, 1);
        says(&mut state, from_app(5, 1), b"four bytes later");
        assert_eq!(why_closed(&state), "a packet is missing");
        assert_eq!(goes_out(&mut state).unwrap().flags, RST);
        assert!(state.ports[&HERE].inbox.is_empty());

        let mut state = one_stream(1, 1);
        says(&mut state, from_app(1, 2), b"");
        assert_eq!(why_closed(&state), "the device took what was never sent");
        assert_eq!(goes_out(&mut state).unwrap().flags, RST);

        // One that ignores the window doesn't fill the memory.
        let mut state = one_stream(1, 1);
        let mut seq = 1;
        while why_closed(&state).is_empty() {
            says(&mut state, from_app(seq, 1), &[1; 40_000]);
            seq += 40_000;
            assert!(state.ports[&HERE].inbox.len() <= HOLDS);
        }
        says(&mut state, from_app(seq, 1), &[1; 40_000]);
        assert!(state.ports[&HERE].inbox.len() <= HOLDS);
    }

    #[test]
    fn the_numbers_go_round() {
        let start = u32::MAX - 150_000;
        let mut state = one_stream(start, start);
        let (mut sent, mut heard) = (start, start);
        for _ in 0..20 {
            let port = state.ports.get_mut(&HERE).unwrap();
            port.outbox.extend(vec![5; 30_000]);
            let tcp = goes_out(&mut state).unwrap();
            assert_eq!(tcp.seq, sent, "no gap");
            sent = sent.wrapping_add(30_000);
            says(&mut state, from_app(heard, sent), &[9; 10_000]);
            heard = heard.wrapping_add(10_000);
            assert_eq!(why_closed(&state), "");
            state.ports.get_mut(&HERE).unwrap().inbox.clear();
            assert_eq!(goes_out(&mut state).unwrap().ack, heard);
        }
        assert!(sent < start && heard < start);
    }

    /// A healthy iPad may say nothing for hours: no stream, its app in the
    /// background, or a still picture. A deaf one owes an answer.
    #[test]
    fn a_quiet_ipad_is_left_alone() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        // Nothing was asked of it.
        let mut state = one_stream(1, 1);
        for hour in 0..5 {
            state.check(at(hour * 3600));
        }
        assert!(goes_out(&mut state).is_none() && state.dead.is_none());

        // Its app sleeps on what it got. The iPad itself answers a call, open
        // or refused, and is asked less and less often.
        let mut calls = 0;
        state.ports.get_mut(&HERE).unwrap().outbox.extend(b"hello");
        assert_eq!(goes_out(&mut state).unwrap().flags, ACK);
        state.owes = Some(start);
        for secs in 0..600 {
            state.check(at(secs));
            while let Some(tcp) = goes_out(&mut state) {
                if tcp.flags != SYN {
                    assert_eq!(tcp.flags, RST, "it ends the call");
                    continue;
                }
                calls += 1;
                assert_eq!(tcp.to, APP_PORT);
                let flags = [RST, SYN | ACK][calls % 2];
                let answer = Tcp {
                    to: tcp.from,
                    flags,
                    ..from_app(0, tcp.seq + 1)
                };
                says(&mut state, answer, b"");
                state.alive(at(secs));
            }
            assert!(state.dead.is_none());
        }
        assert!((5..=8).contains(&calls), "{calls} calls in ten minutes");
        assert_eq!(state.ports.len(), 1);

        // Once it moves on, everything counts from the beginning.
        says(&mut state, from_app(1, 6), b"");
        state.alive(at(600));
        assert!(state.owes.is_none() && state.evaded == 0);

        // It says nothing at all, for hours. It may be locked, so it is kept
        // and asked only once.
        state.ports.get_mut(&HERE).unwrap().outbox.extend(b"hello");
        goes_out(&mut state).unwrap();
        state.owes = Some(at(600));
        let mut call = None;
        for secs in 600..8000 {
            state.check(at(secs));
            assert_eq!(state.silent, secs >= 605, "{secs}");
            if let Some(tcp) = goes_out(&mut state) {
                assert!(call.replace(tcp).is_none(), "asked twice");
            }
        }
        assert!(state.dead.is_none());
        // It wakes, and its app speaks before the iPad answers.
        for _ in 0..3 {
            let heard = state.ports[&HERE].heard;
            says(&mut state, from_app(heard, 6), b"here again");
            state.alive(at(8000));
        }
        let call = call.unwrap();
        let answer = Tcp {
            to: call.from,
            flags: SYN | ACK,
            ..from_app(0, call.seq + 1)
        };
        says(&mut state, answer, b"");
        state.alive(at(8001));
        assert!(state.dead.is_none() && !state.silent && state.asked.is_none());

        // The PC slept in the middle of it: that is nobody's silence.
        let mut state = one_stream(1, 1);
        state.owes = Some(start);
        state.check(at(8 * 3600));
        assert!(state.dead.is_none());
        assert_eq!(goes_out(&mut state).unwrap().flags, SYN);
    }

    /// Awake for sure, for it goes on speaking, but it takes nothing and answers
    /// no call.
    #[test]
    fn an_ipad_that_speaks_and_hears_nothing_is_noticed() {
        let start = Instant::now();
        let mut state = one_stream(1, 1);
        state.ports.get_mut(&HERE).unwrap().outbox.extend(b"hello");
        goes_out(&mut state).unwrap();
        state.owes = Some(start);
        let mut quarter = 0;
        while state.dead.is_none() {
            quarter += 1;
            let now = start + Duration::from_millis(250 * quarter);
            let heard = state.ports[&HERE].heard;
            says(&mut state, from_app(heard, 1), b"still here");
            state.alive(now);
            state.check(now);
            while goes_out(&mut state).is_some() {}
        }
        // Asked after three seconds, and two more to answer.
        assert!((20..=22).contains(&quarter), "{quarter} quarters");
        assert!(state.ports[&HERE].closed.is_some());
    }

    #[test]
    fn no_packet_makes_it_panic() {
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut any = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        for round in 0..2000 {
            let mut state = one_stream(any(1 << 32) as u32, any(1 << 32) as u32);
            if round % 2 == 0 {
                let port = state.ports.get_mut(&HERE).unwrap();
                (port.open, port.syn) = (false, true);
            }
            let mut splitter = Splitter::default();
            for _ in 0..40 {
                let heard = state.ports.get(&HERE).map_or(0, |port| port.heard);
                let tcp = Tcp {
                    seq: heard.wrapping_add(any(3) as u32 / 2),
                    ack: any(1 << 32) as u32,
                    flags: any(256) as u8,
                    ..from_app(0, 0)
                };
                let data = vec![3; any(300) as usize];
                let mut p = packet(Some((0, 0)), TCP, Some(tcp), &data);
                for _ in 0..any(4) {
                    let at = any(p.len() as u64) as usize;
                    p[at] = any(256) as u8;
                }
                p.truncate(p.len() - any(5) as usize / 4);
                splitter.push(&p);
                loop {
                    match splitter.cut() {
                        Ok(Some(p)) if p.len() >= 16 && be32(&p, 0) == TCP => {
                            let _ = state.heard(&p);
                            state.alive(Instant::now());
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(_) => splitter = Splitter::default(),
                    }
                }
                while state.next_packet().is_some() {}
            }
        }
    }
}
