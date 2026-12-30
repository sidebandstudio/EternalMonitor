//! View this PC over WebRTC. The hosted page and PC exchange their session
//! descriptions through the relay. The test harness can also serve local files.

mod door;
mod relay;
mod saved;
pub use door::{Door, Invitation};
pub use saved::SavedBrowser;
mod audio;
mod input;
mod limits;
mod login;
mod peer;
mod report;
#[cfg(feature = "test-hooks")]
mod server;
mod session;
mod video;

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

#[cfg(feature = "test-hooks")]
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
const QUOTING: [&str; 10] = [
    "str0m",
    "str0m_proto",
    "is",
    "dimpl",
    "sctp_proto",
    "hyper",
    "hyper_util",
    "ureq",
    "ureq_proto",
    "rustls",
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
    /// The local test harness.
    #[cfg(feature = "test-hooks")]
    pub fn start(port: u16, shared: SharedControl) -> io::Result<Self> {
        Self::launch(port, shared, None)
    }

    /// A local relay for the integration test, with a fresh in-memory book.
    #[cfg(feature = "test-hooks")]
    pub fn test_relay(port: u16, shared: SharedControl) -> io::Result<Self> {
        Self::launch(0, shared, Some(format!("http://127.0.0.1:{port}")))
    }

    fn launch(port: u16, shared: SharedControl, origin: Option<String>) -> io::Result<Self> {
        let setup = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            // Two listeners and a short request to release a long poll
            // when the list of remembered browsers changes.
            .max_blocking_threads(3)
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
        let address = SocketAddr::from((IpAddr::V4(ip), port));
        let (serving, following) = watch::channel(Some(ip));
        let serving = Arc::new(serving);
        let (held, running) = mpsc::channel(1);
        let context = Context {
            shared,
            serving: following,
            views: views.handle().clone(),
            _running: held,
        };
        let address = match origin {
            Some(origin) => {
                setup.spawn(relay::run(origin, context, Arc::clone(&serving)));
                address
            }
            #[cfg(feature = "test-hooks")]
            None => {
                let listener = setup.block_on(TcpListener::bind(address))?;
                let address = listener.local_addr()?;
                let server = server::Server::new(context, Arc::clone(&serving));
                setup.spawn(server.run(listener));
                address
            }
            #[cfg(not(feature = "test-hooks"))]
            None => return Err(io::ErrorKind::InvalidInput.into()),
        };
        info!("Browser viewer ready");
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
        #[cfg(feature = "test-hooks")]
        if let Ok(port) = std::env::var("ETERNAL_BROWSER_PORT") {
            return match Self::start(port.trim().parse().ok()?, shared) {
                Ok(viewer) => Some(viewer),
                Err(error) => {
                    let in_use = error.kind() == io::ErrorKind::AddrInUse;
                    warn!(%error, in_use, "The browser viewer is off until EternalMonitor starts again; everything else works");
                    None
                }
            };
        }
        let door = shared.pairing.lock().browser_door();
        door.open_book();
        Self::launch(0, shared, Some(relay::origin()?)).ok()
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
