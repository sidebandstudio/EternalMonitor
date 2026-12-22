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
//! any iPad, but always a paired one. The rest are the parts of that which
//! can be tested alone.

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
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, watch};
use tracing::{info, warn};

use crate::control::SharedControl;
use session::{Context, Serving};

/// Where the page is, unless `ETERNAL_BROWSER_PORT` says otherwise.
pub const DEFAULT_PORT: u16 = 8787;

/// The viewer's threads. A panic on one ends one browser's connection, not
/// the stream (`crate::startup`).
pub const SETUP_THREAD: &str = "browser-setup";
pub const VIEW_THREAD: &str = "browser-view";

/// The libraries whose log lines can quote what a browser sent.
const QUOTING: [&str; 7] = [
    "str0m",
    "str0m_proto",
    "is",
    "dimpl",
    "sctp_proto",
    "hyper",
    "hyper_util",
];

/// Whether a log line may be kept. Those libraries' never are, at any level
/// asked for: the viewer logs what matters of theirs in its own words.
pub fn may_log(metadata: &tracing::Metadata<'_>) -> bool {
    let library = metadata.target().split("::").next().unwrap_or_default();
    !QUOTING.contains(&library)
}

/// The running viewer. Its threads are its own, apart from the stream's.
/// Everything before a browser is paired happens on one of them, behind
/// everything else the PC does; views have theirs.
pub struct BrowserViewer {
    setup: Runtime,
    views: Runtime,
    address: SocketAddr,
    serving: Arc<watch::Sender<Serving>>,
    /// Closes once every browser's task has ended.
    running: mpsc::Receiver<()>,
}

impl BrowserViewer {
    /// Starts serving the page on `port` of the network the stream uses.
    pub fn start(port: u16, shared: SharedControl) -> io::Result<Self> {
        let setup = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .thread_name(SETUP_THREAD)
            .on_thread_start(step_back)
            .enable_all()
            .build()?;
        let mut views = tokio::runtime::Builder::new_multi_thread();
        views
            .worker_threads(2)
            .thread_name(VIEW_THREAD)
            .enable_all();
        // They send live video, like the stream's own threads.
        #[cfg(target_os = "macos")]
        views.on_thread_start(crate::capture::timing::set_stream_qos);
        let views = views.build()?;

        let ip = crate::network::listen_ip_now(&shared.listen_on.lock());
        let listener = setup.block_on(TcpListener::bind((IpAddr::V4(ip), port)))?;
        let address = listener.local_addr()?;
        let (serving, following) = watch::channel(Some(ip));
        let serving = Arc::new(serving);
        let (held, running) = mpsc::channel(1);
        let context = Context {
            shared,
            serving: following,
            views: views.handle().clone(),
            _running: held,
        };
        let server = server::Server::new(context, Arc::clone(&serving));
        setup.spawn(server.run(listener));
        info!(%address, "Browser viewer ready");
        Ok(Self {
            setup,
            views,
            address,
            serving,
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
        self.serving.send_replace(None);
        let ended = async { while self.running.recv().await.is_some() {} };
        let ended = self
            .views
            .block_on(async { tokio::time::timeout(limit, ended).await });
        if ended.is_err() {
            warn!("A browser's view did not end in time");
        }
        self.setup.shutdown_background();
        self.views.shutdown_background();
    }
}

/// Puts the calling thread behind the PC's other work.
fn step_back() {
    #[cfg(windows)]
    {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        // As it was if Windows refuses.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    }
}
