//! The two pipes of the interface apps are reached through, whatever driver is
//! behind them: Apple's, or a stand-in in the tests.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;

use super::mux::Pipe;

/// The most that is asked for in one read.
const READS: usize = 32 * 1024;

/// An open device that takes several requests at once.
pub trait Driver: Send + Sync + 'static {
    /// A request on its way. Its buffer lives until [`Driver::end`].
    type Request: Send;
    /// Sends a request with `len` bytes of `buffer` for both directions.
    fn begin(&self, code: u32, buffer: Vec<u8>, len: usize) -> io::Result<Self::Request>;
    /// Waits until a request is done: its buffer, and how much is in it.
    fn end(&self, request: Self::Request) -> io::Result<(Vec<u8>, usize)>;
    /// Ends one request that waits, or all of them.
    fn cancel(&self, request: Option<&Self::Request>);
}

/// The requests for the two pipes.
#[derive(Clone, Copy, Debug)]
pub struct Codes {
    pub read: u32,
    pub write: u32,
    /// They end what waits on each pipe.
    pub abort: [u32; 2],
    /// The largest USB packet of the pipe that writes.
    pub packet: usize,
}

pub struct Interface<D: Driver> {
    driver: D,
    codes: Codes,
    closed: AtomicBool,
    /// The write that may not be on the cable yet.
    going: Mutex<Option<D::Request>>,
}

impl<D: Driver> Interface<D> {
    pub fn new(driver: D, codes: Codes) -> Self {
        Self {
            driver,
            codes,
            closed: AtomicBool::new(false),
            going: Mutex::new(None),
        }
    }

    /// Closing ends the requests that wait at that moment. One that begins
    /// just then would wait on, and take the answers of the next owner.
    fn begin(&self, code: u32, buffer: Vec<u8>, len: usize) -> io::Result<D::Request> {
        let request = self.driver.begin(code, buffer, len)?;
        if self.closed.load(Ordering::SeqCst) {
            self.driver.cancel(Some(&request));
        }
        Ok(request)
    }
}

impl<D: Driver> Pipe for Interface<D> {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(READS);
        let request = self.begin(self.codes.read, vec![0; len], len)?;
        let (data, n) = self.driver.end(request)?;
        if n > len {
            let why = format!("the driver says it read {n} bytes of {len}");
            return Err(io::Error::other(why));
        }
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }

    fn write(&self, mut bytes: Vec<u8>) -> io::Result<()> {
        let len = bytes.len();
        if bytes.is_empty() {
            // Windows wants an address for nothing too.
            bytes.push(0);
        }
        let request = self.begin(self.codes.write, bytes, len)?;
        *self.going.lock() = Some(request);
        Ok(())
    }

    /// Only the thread that writes comes here.
    fn written(&self) -> io::Result<()> {
        let going = self.going.lock().take();
        going.map_or(Ok(()), |going| self.driver.end(going).map(drop))
    }

    fn packet(&self) -> usize {
        self.codes.packet
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        // First, because the driver may not answer what comes after it.
        self.driver.cancel(None);
        for code in self.codes.abort {
            if let Ok(request) = self.driver.begin(code, vec![0; 1], 0) {
                let _ = self.driver.end(request);
            }
        }
    }
}

impl<D: Driver> Drop for Interface<D> {
    fn drop(&mut self) {
        // Windows may still read from its buffer.
        if let Some(request) = self.going.get_mut().take() {
            self.driver.cancel(None);
            let _ = self.driver.end(request);
        }
    }
}
