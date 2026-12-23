//! As much of a WebSocket client as OBS needs: text both ways, with a
//! program on this computer.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use base64::prelude::{Engine, BASE64_STANDARD};
use parking_lot::Mutex;

const CONNECTS: Duration = Duration::from_millis(500);
/// How long the other side may take for its first words.
const ANSWERS: Duration = Duration::from_secs(3);
/// No list of scenes comes near this.
const LONGEST: u64 = 8 << 20;

const TEXT: u8 = 1;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

#[derive(Debug, PartialEq)]
pub(super) enum Message {
    Text(String),
    /// With the reason's number.
    Closed(Option<u16>),
}

pub(super) struct Socket {
    read: BufReader<TcpStream>,
    write: Sender,
}

/// Sends from any thread.
#[derive(Clone)]
pub(super) struct Sender(Arc<Mutex<TcpStream>>);

impl Sender {
    pub fn text(&self, text: &str) -> io::Result<()> {
        self.frame(TEXT, text.as_bytes())
    }

    /// Ends the connection, also for whoever waits for a message.
    pub fn close(&self) {
        let _ = self.frame(CLOSE, &1000u16.to_be_bytes());
        let _ = self.0.lock().shutdown(std::net::Shutdown::Both);
    }

    fn frame(&self, kind: u8, body: &[u8]) -> io::Result<()> {
        let mut mask = [0; 4];
        getrandom::fill(&mut mask).map_err(io::Error::other)?;
        let mut frame = vec![0x80 | kind];
        match body.len() {
            len @ 0..=125 => frame.push(0x80 | len as u8),
            len @ 126..=0xFFFF => {
                frame.push(0x80 | 126);
                frame.extend((len as u16).to_be_bytes());
            }
            len => {
                frame.push(0x80 | 127);
                frame.extend((len as u64).to_be_bytes());
            }
        }
        frame.extend(mask);
        frame.extend(body.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
        self.0.lock().write_all(&frame)
    }
}

impl Socket {
    pub fn connect(port: u16) -> io::Result<Self> {
        let stream = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), CONNECTS)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(ANSWERS))?;
        stream.set_write_timeout(Some(ANSWERS))?;
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(io::Error::other)?;
        let key = BASE64_STANDARD.encode(nonce);
        (&stream).write_all(
            format!(
                "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n\
                 Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            )
            .as_bytes(),
        )?;
        let write = Sender(Arc::new(Mutex::new(stream.try_clone()?)));
        let mut read = BufReader::new(stream);
        let answer = head(&mut read)?;
        let accepted = answer.lines().any(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.eq_ignore_ascii_case("sec-websocket-accept") && value.trim() == accept(&key)
            })
        });
        if !answer.starts_with("HTTP/1.1 101") || !accepted {
            return Err(io::Error::other("no WebSocket there"));
        }
        Ok(Self { read, write })
    }

    pub fn sender(&self) -> Sender {
        self.write.clone()
    }

    /// From now on a message may take as long as it likes.
    pub fn wait_for_ever(&self) -> io::Result<()> {
        self.read.get_ref().set_read_timeout(None)
    }

    pub fn next(&mut self) -> io::Result<Message> {
        let mut text = Vec::new();
        loop {
            let [first, second] = self.bytes()?;
            let len = match second & 0x7F {
                126 => u16::from_be_bytes(self.bytes()?).into(),
                127 => u64::from_be_bytes(self.bytes()?),
                len => len.into(),
            };
            if len + text.len() as u64 > LONGEST || second & 0x80 != 0 {
                return Err(io::Error::other("not a frame of a server"));
            }
            let mut body = vec![0; len as usize];
            self.read.read_exact(&mut body)?;
            match first & 0x0F {
                CLOSE => {
                    let code = body.first_chunk().map(|code| u16::from_be_bytes(*code));
                    return Ok(Message::Closed(code));
                }
                PING => self.write.frame(PONG, &body)?,
                PONG => {}
                _ => {
                    text.extend(body);
                    if first & 0x80 != 0 {
                        let text = String::from_utf8(text).map_err(io::Error::other)?;
                        return Ok(Message::Text(text));
                    }
                }
            }
        }
    }

    fn bytes<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut bytes = [0; N];
        self.read.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}

/// Everything up to the empty line.
fn head(read: &mut impl BufRead) -> io::Result<String> {
    let mut head = String::new();
    let mut read = read.take(16 << 10);
    while !head.ends_with("\r\n\r\n") {
        if read.read_line(&mut head)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
    Ok(head)
}

/// What a server makes of `key`, to show that it speaks WebSocket.
fn accept(key: &str) -> String {
    let text = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let algorithm = &ring::digest::SHA1_FOR_LEGACY_USE_ONLY;
    BASE64_STANDARD.encode(ring::digest::digest(algorithm, text.as_bytes()))
}

/// The other end, for the tests.
#[cfg(test)]
pub(super) mod server {
    use super::*;

    pub struct Peer {
        read: BufReader<TcpStream>,
    }

    impl Peer {
        pub fn accept(stream: TcpStream) -> Self {
            let mut read = BufReader::new(stream);
            let asked = head(&mut read).unwrap();
            let key = asked
                .lines()
                .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
                .unwrap();
            let answer = format!(
                "HTTP/1.1 101 Switching Protocols\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                super::accept(key)
            );
            read.get_mut().write_all(answer.as_bytes()).unwrap();
            Self { read }
        }

        /// One that is connected already, to say something more.
        pub fn on(stream: TcpStream) -> Self {
            let read = BufReader::new(stream);
            Self { read }
        }

        pub fn send(&mut self, first: u8, body: &[u8]) {
            let mut frame = vec![first];
            if body.len() < 126 {
                frame.push(body.len() as u8);
            } else {
                frame.push(126);
                frame.extend((body.len() as u16).to_be_bytes());
            }
            frame.extend(body);
            let _ = self.read.get_mut().write_all(&frame);
        }

        pub fn text(&mut self, text: &str) {
            self.send(0x80 | TEXT, text.as_bytes());
        }

        /// The next text, or None when the client is gone.
        pub fn hear(&mut self) -> Option<String> {
            let mut head = [0; 2];
            self.read.read_exact(&mut head).ok()?;
            let mut len = usize::from(head[1] & 0x7F);
            if len == 126 {
                let mut long = [0; 2];
                self.read.read_exact(&mut long).ok()?;
                len = u16::from_be_bytes(long).into();
            }
            let mut mask = [0; 4];
            self.read.read_exact(&mut mask).ok()?;
            let mut body = vec![0; len];
            self.read.read_exact(&mut body).ok()?;
            for (byte, mask) in body.iter_mut().zip(mask.iter().cycle()) {
                *byte ^= mask;
            }
            (head[0] & 0x0F != CLOSE).then(|| String::from_utf8(body).unwrap())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn the_answer_to_a_key_is_the_one_in_the_standard() {
        assert_eq!(
            accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn text_goes_both_ways_in_pieces_and_with_a_ping_between() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let long = "Szene ".repeat(100);
        let heard = std::thread::spawn({
            let long = long.clone();
            move || {
                let mut peer = server::Peer::accept(listener.accept().unwrap().0);
                peer.send(TEXT, "Hal".as_bytes());
                peer.send(0x80 | PING, b"?");
                peer.send(0x80, "lo".as_bytes());
                peer.text(&long);
                let heard = [peer.hear(), peer.hear()];
                peer.send(0x80 | CLOSE, &4009u16.to_be_bytes());
                heard
            }
        });
        let mut socket = Socket::connect(port).unwrap();
        assert_eq!(socket.next().unwrap(), Message::Text("Hallo".into()));
        assert_eq!(socket.next().unwrap(), Message::Text(long.clone()));
        socket.sender().text(&long).unwrap();
        assert_eq!(socket.next().unwrap(), Message::Closed(Some(4009)));
        // The first is the answer to the ping.
        assert_eq!(heard.join().unwrap(), [Some("?".into()), Some(long)]);
    }

    #[test]
    fn something_else_on_the_port_is_no_connection() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let other = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
            let _ = stream.read_to_end(&mut Vec::new());
        });
        assert!(Socket::connect(port).is_err());
        other.join().unwrap();
    }
}
