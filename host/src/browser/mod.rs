//! The browser viewer: view and control this PC from a browser on the same
//! network, over WebRTC. Built only with the `browser-viewer` feature.
//!
//! ```text
//! browser ── HTTP ──▶ server ── offer ──▶ peer (WebRTC, one a browser)
//!                                           │  login, then
//!                                           ▼
//!                       session ◀──▶ transport::browser ◀──▶ the host's session
//! ```
//!
//! [`server`] gives out the page and answers its offers. [`peer`] is one
//! browser's connection. [`session`] logs it in and carries pictures, audio,
//! input and reports between it and the transport, where it is a client like
//! any iPad. The rest are the parts of that which can be tested alone.

mod audio;
mod input;
mod limits;
mod login;
mod peer;
mod report;
mod server;
mod session;
mod video;

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tracing::{info, warn};

use crate::control::SharedControl;
use crate::transport::browser::THREAD;

/// Where the page is, unless `ETERNAL_BROWSER_PORT` says otherwise.
pub const DEFAULT_PORT: u16 = 8787;

/// The running viewer. Its threads are its own: whatever a browser does, the
/// stream's keep theirs.
pub struct BrowserViewer {
    runtime: tokio::runtime::Runtime,
    address: SocketAddr,
    shutdown: watch::Sender<bool>,
    /// Closes once every browser's task has ended.
    running: mpsc::Receiver<()>,
}

impl BrowserViewer {
    /// Starts serving the page on `port` of the network the stream uses.
    pub fn start(port: u16, shared: SharedControl) -> io::Result<Self> {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.worker_threads(2).thread_name(THREAD).enable_all();
        // It sends live video, like the stream's own threads.
        #[cfg(target_os = "macos")]
        builder.on_thread_start(crate::capture::timing::set_stream_qos);
        let runtime = builder.build()?;
        let ip = crate::network::listen_ip_now(&shared.listen_on.lock());
        let listener = runtime.block_on(TcpListener::bind((IpAddr::V4(ip), port)))?;
        let address = listener.local_addr()?;
        let (shutdown, stopped) = watch::channel(false);
        let (held, running) = mpsc::channel(1);
        runtime.spawn(server::Server::new(shared, stopped, held).run(listener));
        info!(%address, "Browser viewer ready");
        Ok(Self {
            runtime,
            address,
            shutdown,
            running,
        })
    }

    /// Starts the viewer for the app. It is an extra: whatever keeps it from
    /// starting is logged, and the app runs without it.
    pub fn start_for_app(shared: SharedControl) -> Option<Self> {
        let port = match std::env::var("ETERNAL_BROWSER_PORT") {
            Ok(port) => port.trim().parse(),
            Err(_) => Ok(DEFAULT_PORT),
        };
        let started = match port {
            Ok(port) => Self::start(port, shared).map_err(|error| (port, error)),
            Err(error) => Err((0, io::Error::new(io::ErrorKind::InvalidInput, error))),
        };
        match started {
            Ok(viewer) => Some(viewer),
            Err((port, error)) => {
                let in_use = error.kind() == io::ErrorKind::AddrInUse;
                warn!(
                    port,
                    %error,
                    in_use,
                    "The browser viewer is off until EternalMonitor starts again; everything else works"
                );
                None
            }
        }
    }

    /// Where the page is served.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Ends every view, telling its browser, and closes the port. Takes at
    /// most `limit`.
    pub fn stop(mut self, limit: Duration) {
        let _ = self.shutdown.send(true);
        let ended = async { while self.running.recv().await.is_some() {} };
        let ended = self
            .runtime
            .block_on(async { tokio::time::timeout(limit, ended).await });
        if ended.is_err() {
            warn!("A browser's view did not end in time");
        }
        self.runtime.shutdown_background();
    }
}
