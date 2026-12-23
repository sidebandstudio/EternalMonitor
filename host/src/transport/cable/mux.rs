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
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tracing::debug;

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
    /// Ends the reads and writes that wait, now and from now on.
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
pub struct Mux(Arc<Shared>);

struct Shared {
    pipe: Arc<dyn Pipe>,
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

    fn wake(&mut self) {
        for waker in [self.reader.take(), self.writer.take()]
            .into_iter()
            .flatten()
        {
            waker.wake();
        }
    }

    fn error(&self) -> Option<io::Error> {
        let (kind, why) = self.closed.as_ref()?;
        Some(io::Error::new(*kind, why.clone()))
    }
}

impl State {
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
        let Some(port) = self.ports.get_mut(&tcp.to) else {
            return Ok(());
        };
        port.window = tcp.window;
        port.acked = tcp.ack;
        if tcp.flags & RST != 0 {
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
                    // was sent. Nothing after this can be trusted.
                    let why = "a packet is missing";
                    port.close(io::ErrorKind::InvalidData, why);
                    port.rst = true;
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

    fn write_all(&self) -> io::Result<()> {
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
                    self.work.wait(&mut state);
                }
            };
            let full = packet.len().is_multiple_of(self.pipe.packet());
            // One write at a time: with several on their way the iPad soon
            // hears nothing more.
            self.pipe.written()?;
            self.pipe.write(packet)?;
            if full {
                // A full last packet doesn't end the transfer; an empty one
                // does.
                self.pipe.written()?;
                self.pipe.write(Vec::new())?;
            }
        }
    }

    fn read_all(&self) -> io::Result<()> {
        let mut buf = vec![0; 64 * 1024];
        let mut splitter = Splitter::default();
        let mut agreed = false;
        loop {
            let n = self.pipe.read(&mut buf)?;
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
                drop(state);
                self.work.notify_one();
            }
        }
    }
}

impl Mux {
    /// Agrees on version 2 with the device. `TimedOut` when it says nothing
    /// for as long as `patience`.
    pub fn start(pipe: Arc<dyn Pipe>, patience: Duration) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            pipe,
            state: Mutex::default(),
            work: Condvar::new(),
            answered: Condvar::new(),
        });
        let hello = packet(None, VERSION, None, &version(2));
        shared.state.lock().first.push_back(hello);
        // From here on a failure ends both threads too.
        let mux = Self(Arc::clone(&shared));
        let reader = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("cable-read".into())
            .spawn(move || {
                if let Err(error) = reader.read_all() {
                    reader.die(&error);
                }
            })?;
        std::thread::Builder::new()
            .name("cable-write".into())
            .spawn(move || {
                if let Err(error) = shared.write_all() {
                    shared.die(&error);
                }
            })?;
        let until = Instant::now() + patience;
        let mut state = mux.0.state.lock();
        while state.version.is_none() && state.dead.is_none() {
            if mux.0.answered.wait_until(&mut state, until).timed_out() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the device doesn't answer",
                ));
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

    /// Opens a port on the device. `ConnectionRefused` when nothing listens.
    pub async fn connect(&self, to: u16) -> io::Result<MuxStream> {
        let stream = {
            let mut state = self.0.state.lock();
            if let Some((kind, why)) = &state.dead {
                return Err(io::Error::new(*kind, why.clone()));
            }
            let mut from = state.last_port.wrapping_add(1).max(1);
            while state.ports.contains_key(&from) {
                from = from.wrapping_add(1).max(1);
            }
            state.last_port = from;
            state.ports.insert(from, Port::new(to));
            MuxStream {
                shared: Arc::clone(&self.0),
                from,
            }
        };
        self.0.work.notify_one();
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

    /// Lets go of the cable, which ends every stream over it.
    pub fn close(&self) {
        let here = io::Error::new(io::ErrorKind::ConnectionAborted, "closed here");
        self.0.die(&here);
        self.0.pipe.close();
    }

    /// Why nothing goes over it any more, once nothing does.
    pub fn dead(&self) -> Option<String> {
        let state = self.0.state.lock();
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
