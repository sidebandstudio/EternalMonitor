//! An iPad that isn't there: its side of the multiplexer, for tests.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use parking_lot::Mutex;

use super::mux::{
    packet, read_tcp, version, Pipe, Splitter, Tcp, ACK, CONTROL, MAGIC, RST, SETUP, SYN, TCP,
    VERSION,
};
use crate::transport::link::PREAMBLE;
use crate::transport::usbmuxd::APP_PORT;

/// Sends everything back.
pub const ECHO: u16 = 7;
/// Takes everything and says nothing.
pub const SINK: u16 = 9;

/// Port 9877 is the app, which sends back every message after the preamble.
/// All ports but these three are closed.
pub struct StandIn {
    to_device: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    from_device: Mutex<mpsc::Receiver<Vec<u8>>>,
    /// A write is on its way.
    going: AtomicBool,
    deaf: AtomicBool,
    /// What waits for it while it sleeps.
    asleep: Mutex<Option<Vec<Vec<u8>>>>,
}

#[derive(Clone, Copy)]
pub struct Manners {
    /// The device cuts its transfers into pieces of this size.
    pub piece: usize,
    pub window: u32,
    /// It says nothing at all.
    pub silent: bool,
    /// Transfers left over from the owner before.
    pub leftovers: bool,
    /// The app is open.
    pub app: bool,
}

impl Default for Manners {
    fn default() -> Self {
        Self {
            piece: 16 * 1024,
            window: 128 * 1024,
            silent: false,
            leftovers: false,
            app: true,
        }
    }
}

impl StandIn {
    pub fn new(manners: Manners) -> Self {
        let (to_device, inbox) = mpsc::channel::<Vec<u8>>();
        let (outbox, from_device) = mpsc::channel();
        std::thread::spawn(move || run(manners, &inbox, &outbox));
        Self {
            to_device: Mutex::new(Some(to_device)),
            from_device: Mutex::new(from_device),
            going: AtomicBool::new(false),
            deaf: AtomicBool::new(false),
            asleep: Mutex::new(None),
        }
    }

    /// From now on it hears nothing more, but it goes on speaking.
    pub fn go_deaf(&self) {
        self.deaf.store(true, Ordering::SeqCst);
    }

    /// It says nothing, and hears everything once it wakes.
    pub fn sleep(&self) {
        *self.asleep.lock() = Some(Vec::new());
    }

    pub fn wake(&self) {
        let waited = self.asleep.lock().take().unwrap_or_default();
        let to = self.to_device.lock();
        for bytes in waited {
            let _ = to.as_ref().expect("still plugged in").send(bytes);
        }
    }
}

fn pulled_out() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the cable was pulled out")
}

impl Pipe for StandIn {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let from = self.from_device.lock();
        let bytes = loop {
            match from.recv_timeout(Duration::from_millis(100)) {
                Ok(bytes) => break bytes,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(pulled_out()),
                Err(_) if self.deaf.load(Ordering::SeqCst) => {
                    break packet(Some((0, 0)), CONTROL, None, b"\x07still here");
                }
                Err(_) => {}
            }
        };
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }

    fn write(&self, bytes: Vec<u8>) -> io::Result<()> {
        if self.going.swap(true, Ordering::SeqCst) {
            // The real one says nothing and soon hears nothing more.
            return Err(io::Error::other("two writes on their way at once"));
        }
        if self.deaf.load(Ordering::SeqCst) {
            return Ok(());
        }
        if let Some(waits) = &mut *self.asleep.lock() {
            waits.push(bytes);
            return Ok(());
        }
        let to = self.to_device.lock();
        let sent = to.as_ref().and_then(|to| to.send(bytes).ok());
        sent.ok_or_else(pulled_out)
    }

    fn written(&self) -> io::Result<()> {
        self.going.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn packet(&self) -> usize {
        512
    }

    /// Also what a pulled cable looks like.
    fn close(&self) {
        self.to_device.lock().take();
    }
}

struct Port {
    seq: u32,
    ack: u32,
    /// What the host may still get, and what waits for it.
    window: u32,
    acked: u32,
    waiting: Vec<u8>,
    preamble: usize,
}

fn run(manners: Manners, inbox: &mpsc::Receiver<Vec<u8>>, outbox: &mpsc::Sender<Vec<u8>>) {
    let mut tx = 0u16;
    let mut ports: HashMap<(u16, u16), Port> = HashMap::new();
    let mut splitter = Splitter::default();
    let mut set_up = false;
    let send = |bytes: Vec<u8>| {
        for piece in bytes.chunks(manners.piece) {
            let _ = outbox.send(piece.to_vec());
        }
    };
    if manners.leftovers {
        send(vec![0xaa; 700]);
    }
    while let Ok(bytes) = inbox.recv() {
        if manners.silent {
            continue;
        }
        splitter.push(&bytes);
        while let Some(p) = splitter.cut().expect("the host sends packets") {
            let protocol = u32::from_be_bytes(p[..4].try_into().unwrap());
            if protocol == VERSION {
                assert_eq!(p.len(), 20, "the version packet has the short header");
                send(packet(None, VERSION, None, &version(2)));
                continue;
            }
            assert_eq!(p[8..12], MAGIC.to_be_bytes());
            let theirs = u16::from_be_bytes([p[12], p[13]]);
            let mut say = |protocol, tcp, data: &[u8]| {
                send(packet(Some((tx, theirs)), protocol, tcp, data));
                tx = tx.wrapping_add(1);
            };
            if protocol == SETUP {
                assert_eq!((theirs, &p[16..]), (0, &[7u8][..]));
                set_up = true;
                say(CONTROL, None, b"\x07stand-in");
                continue;
            }
            assert!(set_up && protocol == TCP);
            let (tcp, at) = read_tcp(&p).expect("a TCP packet");
            let data = &p[at..];
            let key = (tcp.from, tcp.to);
            let reply = |port: &Port, flags| Tcp {
                from: tcp.to,
                to: tcp.from,
                seq: port.seq,
                ack: port.ack,
                flags,
                window: manners.window,
            };
            if tcp.flags & SYN != 0 {
                let mut port = Port {
                    seq: 0,
                    ack: tcp.seq + 1,
                    window: tcp.window,
                    acked: 0,
                    waiting: Vec::new(),
                    preamble: 0,
                };
                let open = [ECHO, SINK].contains(&tcp.to) || tcp.to == APP_PORT && manners.app;
                if !open {
                    say(TCP, Some(reply(&port, RST)), b"Connection refused");
                    continue;
                }
                say(TCP, Some(reply(&port, SYN | ACK)), &[]);
                port.seq = 1;
                port.acked = 1;
                ports.insert(key, port);
                continue;
            }
            if tcp.flags & RST != 0 {
                ports.remove(&key);
                continue;
            }
            let Some(port) = ports.get_mut(&key) else {
                continue;
            };
            assert_eq!(tcp.seq, port.ack, "the host's data is in order");
            port.ack = port.ack.wrapping_add(data.len() as u32);
            port.window = tcp.window;
            port.acked = tcp.ack;
            match tcp.to {
                ECHO => port.waiting.extend(data),
                APP_PORT => {
                    let start = (PREAMBLE.len() - port.preamble).min(data.len());
                    assert_eq!(
                        data[..start],
                        PREAMBLE[port.preamble..port.preamble + start]
                    );
                    port.preamble += start;
                    port.waiting.extend(&data[start..]);
                }
                _ => {}
            }
            let mut said = false;
            while !port.waiting.is_empty() {
                let flying = port.seq.wrapping_sub(port.acked);
                let room = port.window.saturating_sub(flying) as usize;
                let n = room.min(port.waiting.len()).min(30_000);
                if n == 0 {
                    break;
                }
                let rest = port.waiting.split_off(n);
                say(TCP, Some(reply(port, ACK)), &port.waiting);
                port.seq = port.seq.wrapping_add(n as u32);
                port.waiting = rest;
                said = true;
            }
            if !said && !data.is_empty() {
                say(TCP, Some(reply(port, ACK)), &[]);
            }
        }
    }
}
