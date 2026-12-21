//! The small web server in front of the viewer: the page's own files, and
//! the one request that starts a view.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Deserialize;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use super::limits::{Connections, Waiting};
use super::peer::{OfferError, Peer};
use super::session;
use crate::control::SharedControl;
use crate::network::listen_ip_now;

/// How long a request may take to arrive, its headers and all of it, with
/// the answer.
const HEADERS_LIMIT: Duration = Duration::from_secs(5);
const REQUEST_LIMIT: Duration = Duration::from_secs(10);
/// A browser's offer is a few kilobytes.
const MAX_SDP: usize = 32 * 1024;
const MAX_BODY: usize = MAX_SDP * 2;
/// The most a request's headers may take.
const MAX_HEADERS: usize = 16 * 1024;
/// How often the server checks which network the stream listens on.
const NETWORK_CHECK: Duration = Duration::from_secs(10);
/// The pause after the system refuses a connection, such as when out of
/// handles.
const ACCEPT_RETRY: Duration = Duration::from_millis(250);

const HTML: &str = "text/html; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const PNG: &str = "image/png";

/// The page, compiled in: path, type and content.
const FILES: [(&str, &str, &[u8]); 6] = [
    ("/", HTML, include_bytes!("page/index.html")),
    ("/viewer.css", CSS, include_bytes!("page/viewer.css")),
    ("/viewer.js", JS, include_bytes!("page/viewer.js")),
    ("/connection.js", JS, include_bytes!("page/connection.js")),
    ("/input.js", JS, include_bytes!("page/input.js")),
    (
        "/icon.png",
        PNG,
        include_bytes!("../../../docs/assets/favicon.png"),
    ),
];
const OFFER: &str = "/offer";

/// Sent with every answer. The page loads its own files and nothing else.
const HEADERS: [(header::HeaderName, &str); 6] = [
    (header::CACHE_CONTROL, "no-store"),
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    (header::X_FRAME_OPTIONS, "DENY"),
    (header::REFERRER_POLICY, "no-referrer"),
    (
        header::HeaderName::from_static("cross-origin-resource-policy"),
        "same-origin",
    ),
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'self'; object-src 'none'; base-uri 'none'; form-action 'none'; \
         frame-ancestors 'none'",
    ),
];

pub(super) struct Server {
    pub shared: SharedControl,
    pub shutdown: watch::Receiver<bool>,
    /// Held by every task; the viewer has stopped once all are dropped.
    pub running: mpsc::Sender<()>,
    connections: Arc<Connections>,
    waiting: Arc<Waiting>,
}

/// The two ends of a request's connection.
#[derive(Clone, Copy)]
struct Ends {
    from: IpAddr,
    local: SocketAddr,
}

impl Server {
    pub fn new(
        shared: SharedControl,
        shutdown: watch::Receiver<bool>,
        running: mpsc::Sender<()>,
    ) -> Self {
        Self {
            shared,
            shutdown,
            running,
            connections: Arc::default(),
            waiting: Arc::default(),
        }
    }

    /// Serves the page until shutdown, on the network the stream uses.
    pub async fn run(self, mut listener: TcpListener) {
        let server = Arc::new(self);
        let mut shutdown = server.shutdown.clone();
        loop {
            let address = tokio::select! {
                biased;
                _ = shutdown.changed() => return,
                address = server.accept(&listener) => address,
            };
            listener = match moved(listener, address).await {
                Ok(listener) => listener,
                Err(error) => {
                    warn!(%address, %error, "The browser viewer is off: it could not follow the chosen network");
                    return;
                }
            };
            info!(%address, "The browser viewer follows the chosen network");
        }
    }

    /// Takes connections until the stream listens on another address, and
    /// returns that.
    async fn accept(self: &Arc<Self>, listener: &TcpListener) -> SocketAddr {
        let bound = listener.local_addr().ok();
        let mut check = tokio::time::interval(NETWORK_CHECK);
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((stream, from)) => self.serve(stream, from.ip()),
                    Err(error) => {
                        debug!(%error, "The browser viewer could not take a connection");
                        tokio::time::sleep(ACCEPT_RETRY).await;
                    }
                },
                _ = check.tick() => {
                    let choice = self.shared.listen_on.lock().clone();
                    let ip = IpAddr::V4(listen_ip_now(&choice));
                    if let Some(bound) = bound.filter(|bound| bound.ip() != ip) {
                        return SocketAddr::new(ip, bound.port());
                    }
                }
            }
        }
    }

    /// Answers one connection, which carries one request.
    fn serve(self: &Arc<Self>, stream: TcpStream, from: IpAddr) {
        let Some(place) = self.connections.admit(from) else {
            return;
        };
        let Ok(local) = stream.local_addr() else {
            return;
        };
        let ends = Ends { from, local };
        let server = Arc::clone(self);
        tokio::spawn(async move {
            let _place = place;
            let service = service_fn(|request| {
                let server = Arc::clone(&server);
                async move { Ok::<_, Infallible>(server.answer(request, ends).await) }
            });
            let connection = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(HEADERS_LIMIT)
                .max_buf_size(MAX_HEADERS)
                .keep_alive(false)
                .serve_connection(TokioIo::new(stream), service);
            let _ = tokio::time::timeout(REQUEST_LIMIT, connection).await;
        });
    }

    async fn answer(&self, request: Request<Incoming>, ends: Ends) -> Response<Full<Bytes>> {
        if !names_this_pc(host(request.headers()), ends.local.port(), pc_name()) {
            return plain(
                StatusCode::MISDIRECTED_REQUEST,
                "Open this page at the PC's own address.",
            );
        }
        let path = request.uri().path();
        if path == OFFER {
            return match *request.method() {
                Method::POST => self.offer(request, ends).await,
                _ => not_allowed("POST"),
            };
        }
        let Some((_, kind, content)) = FILES.iter().find(|(file, ..)| *file == path) else {
            return plain(StatusCode::NOT_FOUND, "Not found.");
        };
        match *request.method() {
            Method::GET => respond(StatusCode::OK, kind, Bytes::from_static(content)),
            _ => not_allowed("GET"),
        }
    }

    /// Answers a browser's WebRTC offer and starts its connection. It has a
    /// place among the waiting ones until it logs in.
    async fn offer(&self, request: Request<Incoming>, ends: Ends) -> Response<Full<Bytes>> {
        #[derive(Deserialize)]
        struct Offer {
            sdp: String,
        }
        let headers = request.headers();
        if !from_this_page(headers) {
            return plain(StatusCode::FORBIDDEN, "Connect from the PC's own page.");
        }
        if !is_json(headers) {
            return plain(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Expected JSON.");
        }
        let body = match Limited::new(request.into_body(), MAX_BODY).collect().await {
            Ok(body) => body.to_bytes(),
            Err(error) if error.is::<http_body_util::LengthLimitError>() => {
                return plain(StatusCode::PAYLOAD_TOO_LARGE, "The offer is too large.");
            }
            Err(_) => return plain(StatusCode::BAD_REQUEST, "The offer did not arrive."),
        };
        let Ok(Offer { sdp }) = serde_json::from_slice(&body) else {
            return plain(StatusCode::BAD_REQUEST, "Expected an offer.");
        };
        if sdp.len() > MAX_SDP {
            return plain(StatusCode::PAYLOAD_TOO_LARGE, "The offer is too large.");
        }
        let IpAddr::V4(local) = ends.local.ip() else {
            return plain(StatusCode::BAD_REQUEST, "Connect over IPv4.");
        };
        let Some(ticket) = self.waiting.admit(ends.from) else {
            return plain(StatusCode::SERVICE_UNAVAILABLE, "Try again in a moment.");
        };
        let (peer, answer) = match Peer::answer(&sdp, local) {
            Ok(answered) => answered,
            Err(OfferError::NoH264) => {
                return plain(
                    StatusCode::NOT_ACCEPTABLE,
                    "This browser can't play H.264 video.",
                );
            }
            Err(OfferError::Malformed(error)) => {
                debug!(%error, "Could not answer a browser's offer");
                return plain(StatusCode::BAD_REQUEST, "The offer can't be answered.");
            }
            Err(OfferError::Io(error)) => {
                warn!(%error, "Could not open a socket for a browser");
                return plain(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "The PC could not open a connection.",
                );
            }
        };
        let running = self.running.clone();
        let (shared, shutdown) = (self.shared.clone(), self.shutdown.clone());
        tokio::spawn(async move {
            let _running = running;
            session::run(peer, ticket, shared, shutdown).await;
        });
        respond(StatusCode::OK, "application/json", answer.into())
    }
}

/// A listener on `address` in place of `listener`, which has to let go of
/// the port first.
async fn moved(listener: TcpListener, address: SocketAddr) -> std::io::Result<TcpListener> {
    drop(listener);
    TcpListener::bind(address).await
}

fn respond(status: StatusCode, kind: &'static str, body: Bytes) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(body));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    for (name, value) in HEADERS {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    response
}

fn plain(status: StatusCode, words: &'static str) -> Response<Full<Bytes>> {
    respond(
        status,
        "text/plain; charset=utf-8",
        Bytes::from_static(words.as_bytes()),
    )
}

fn not_allowed(allowed: &'static str) -> Response<Full<Bytes>> {
    let mut response = plain(StatusCode::METHOD_NOT_ALLOWED, "Not allowed.");
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allowed));
    response
}

/// The only Host header, if there is exactly one.
fn host(headers: &HeaderMap) -> &str {
    let mut hosts = headers.get_all(header::HOST).iter();
    match (hosts.next(), hosts.next()) {
        (Some(host), None) => host.to_str().unwrap_or(""),
        _ => "",
    }
}

/// This PC's name, as other devices on the network look it up.
fn pc_name() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|name| !name.is_empty())
}

/// Whether `host` is one of the ways to name this PC: an IPv4 address,
/// localhost, or the PC's own name, with the server's port.
fn names_this_pc(host: &str, port: u16, pc_name: Option<String>) -> bool {
    let (name, its_port) = match host.rsplit_once(':') {
        Some((name, its_port)) => (name, its_port.parse().ok()),
        None => (host, Some(80)),
    };
    if its_port != Some(port) {
        return false;
    }
    name.parse::<Ipv4Addr>().is_ok()
        || name.eq_ignore_ascii_case("localhost")
        || pc_name.is_some_and(|pc_name| {
            // A network with mDNS adds ".local".
            let bare = match name
                .len()
                .checked_sub(6)
                .and_then(|at| name.split_at_checked(at))
            {
                Some((bare, end)) if end.eq_ignore_ascii_case(".local") => bare,
                _ => name,
            };
            bare.eq_ignore_ascii_case(&pc_name)
        })
}

/// Whether the page this server gave out sent the request.
fn from_this_page(headers: &HeaderMap) -> bool {
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let (Some(origin), None) = (origins.next(), origins.next()) else {
        return false;
    };
    origin
        .to_str()
        .ok()
        .and_then(|origin| origin.strip_prefix("http://"))
        .is_some_and(|origin| origin.eq_ignore_ascii_case(host(headers)))
}

fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok())
        .and_then(|kind| kind.split(';').next())
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_opens_at_the_pcs_own_addresses_and_names() {
        let named = |host: &str| names_this_pc(host, 8787, Some("DESK-1".into()));
        for host in [
            "192.0.2.10:8787",
            "127.0.0.1:8787",
            "localhost:8787",
            "LocalHost:8787",
            "desk-1:8787",
            "Desk-1.local:8787",
        ] {
            assert!(named(host), "{host}");
        }
        for host in [
            "",
            "192.0.2.10",
            "192.0.2.10:80",
            "192.0.2.10:8787:8787",
            "example.com:8787",
            "desk-1.example.com:8787",
            "xdesk-1.local:8787",
            ".local:8787",
            "192.0.2.10.example.com:8787",
            "[::1]:8787",
        ] {
            assert!(!named(host), "{host}");
        }
        assert!(!names_this_pc("desk-1:8787", 8787, None));
        assert!(names_this_pc("192.0.2.10", 80, None));
    }

    fn headers(pairs: &[(header::HeaderName, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| (name.clone(), HeaderValue::from_static(value)))
            .collect()
    }

    #[test]
    fn an_offer_comes_from_the_page_itself() {
        use header::{HOST, ORIGIN};
        let page = (HOST, "192.0.2.10:8787");
        assert!(from_this_page(&headers(&[
            page.clone(),
            (ORIGIN, "http://192.0.2.10:8787"),
        ])));
        for origin in [
            "http://192.0.2.10",
            "http://192.0.2.11:8787",
            "https://192.0.2.10:8787",
            "http://example.com",
            "null",
            "",
        ] {
            let request = headers(&[page.clone(), (ORIGIN, origin)]);
            assert!(!from_this_page(&request), "{origin}");
        }
        assert!(!from_this_page(&headers(std::slice::from_ref(&page))));
        let mut twice = headers(&[page, (ORIGIN, "http://192.0.2.10:8787")]);
        twice.append(ORIGIN, HeaderValue::from_static("http://example.com"));
        assert!(!from_this_page(&twice));
    }

    #[test]
    fn a_request_names_one_host() {
        let mut twice = headers(&[(header::HOST, "192.0.2.10:8787")]);
        assert_eq!(host(&twice), "192.0.2.10:8787");
        twice.append(header::HOST, HeaderValue::from_static("192.0.2.11:8787"));
        assert_eq!(host(&twice), "");
    }

    #[test]
    fn only_json_is_an_offer() {
        for (kind, json) in [
            ("application/json", true),
            ("Application/JSON; charset=utf-8", true),
            ("text/plain", false),
            ("application/x-www-form-urlencoded", false),
        ] {
            assert_eq!(is_json(&headers(&[(header::CONTENT_TYPE, kind)])), json);
        }
        assert!(!is_json(&HeaderMap::new()));
    }

    #[test]
    fn every_answer_carries_the_same_headers() {
        for response in [
            respond(StatusCode::OK, HTML, Bytes::new()),
            plain(StatusCode::NOT_FOUND, "Not found."),
            not_allowed("GET"),
        ] {
            for (name, value) in HEADERS {
                assert_eq!(response.headers()[&name], value);
            }
        }
    }

    /// Settings > Troubleshooting > Listen on, changed while it runs.
    #[tokio::test(start_paused = true)]
    async fn the_page_moves_to_the_chosen_network() {
        let shared = SharedControl::new(0, 15_000_000);
        let (_shutdown, stopped) = watch::channel(false);
        let (running, _ended) = mpsc::channel(1);
        let server = Arc::new(Server::new(shared.clone(), stopped, running));
        let everywhere = TcpListener::bind("0.0.0.0:0").await.unwrap();
        let port = everywhere.local_addr().unwrap().port();
        let accept = server.accept(&everywhere);
        assert!(tokio::time::timeout(NETWORK_CHECK * 3, accept)
            .await
            .is_err());
        // One that isn't connected leaves this PC only.
        *shared.listen_on.lock() = crate::network::ListenOn::Adapter("unplugged".into());
        let address = server.accept(&everywhere).await;
        assert_eq!(address, SocketAddr::from(([127, 0, 0, 1], port)));
        let here = moved(everywhere, address).await.unwrap();
        assert_eq!(here.local_addr().unwrap(), address);
    }

    /// The policy allows no inline code or styles, so the page has none.
    #[test]
    fn the_page_is_made_of_its_own_files() {
        let page = std::str::from_utf8(FILES[0].2).unwrap();
        for file in ["/viewer.css", "/viewer.js", "/icon.png"] {
            assert!(FILES.iter().any(|(path, ..)| *path == file));
            assert!(page.contains(&format!("\"{file}\"")), "{file}");
        }
        assert!(!page.contains("<style") && !page.contains("style="));
        let scripts = page.matches("<script").count();
        assert_eq!(
            page.matches("<script type=\"module\" src=").count(),
            scripts
        );
    }
}
