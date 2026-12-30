//! The small web server in front of the viewer: the page's own files, and
//! the one request that starts a view.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Deserialize;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tracing::{debug, info, warn};

use super::limits::Places;
use super::login::paired_before;
use super::peer::{OfferError, Peer};
use super::session::{self, Context, Serving};
use crate::network::{listen_ip_now, ListenOn};

/// How long a request may take to arrive, its headers and all of it, with
/// the answer.
const HEADERS_LIMIT: Duration = Duration::from_secs(5);
const REQUEST_LIMIT: Duration = Duration::from_secs(10);
/// A browser's offer is a few kilobytes.
const MAX_SDP: usize = 32 * 1024;
const MAX_BODY: usize = MAX_SDP * 2;
/// The most a request's headers may take.
const MAX_HEADERS: usize = 16 * 1024;
/// Connections to the server, in all and from one address. A browser opens a
/// handful to load the page, each closed once answered.
const CONNECTIONS: (usize, usize) = (32, 8);
const NEWCOMERS: (usize, usize) = (8, 2);
const RETURNING: (usize, usize) = (4, 2);
/// How often the server looks at the Listen on setting, and how often it
/// looks up the address of the network chosen there.
const CHOICE_CHECK: Duration = Duration::from_secs(1);
const NETWORK_CHECK: Duration = Duration::from_secs(10);
/// The pause after the system refuses a connection, such as when out of
/// handles.
const ACCEPT_RETRY: Duration = Duration::from_millis(250);

const HTML: &str = "text/html; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const PNG: &str = "image/png";

/// The page, compiled in: path, type and content.
const FILES: [(&str, &str, &[u8]); 11] = [
    ("/", HTML, include_bytes!("page/index.html")),
    ("/viewer.css", CSS, include_bytes!("page/viewer.css")),
    ("/viewer.js", JS, include_bytes!("page/viewer.js")),
    ("/connection.js", JS, include_bytes!("page/connection.js")),
    ("/door.js", JS, include_bytes!("web/test-door.js")),
    ("/input.js", JS, include_bytes!("page/input.js")),
    ("/words.js", JS, include_bytes!("page/words.js")),
    (
        "/viewer.webmanifest",
        "application/manifest+json",
        include_bytes!("page/viewer.webmanifest"),
    ),
    (
        "/regular.woff2",
        "font/woff2",
        include_bytes!("../../../docs/assets/fonts/Geist-Regular.woff2"),
    ),
    (
        "/semibold.woff2",
        "font/woff2",
        include_bytes!("../../../docs/assets/fonts/Geist-SemiBold.woff2"),
    ),
    (
        "/icon.png",
        PNG,
        include_bytes!("../../../docs/assets/icon.png"),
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
    context: Context,
    /// Tells every browser where the page is served now.
    serving: Arc<watch::Sender<Serving>>,
    connections: Arc<Places>,
    newcomers: Arc<Places>,
    returning: Arc<Places>,
}

/// The two ends of a request's connection.
#[derive(Clone, Copy)]
struct Ends {
    from: IpAddr,
    local: SocketAddr,
}

impl Server {
    pub fn new(context: Context, serving: Arc<watch::Sender<Serving>>) -> Self {
        let places = |(all, each)| Places::new(all, each);
        Self {
            context,
            serving,
            connections: places(CONNECTIONS),
            newcomers: places(NEWCOMERS),
            returning: places(RETURNING),
        }
    }

    /// Serves the page until the viewer stops, on the network the stream
    /// uses. Views on another one end as it moves.
    pub async fn run(self, mut listener: TcpListener) {
        let server = Arc::new(self);
        let mut serving = server.context.serving.clone();
        loop {
            let address = tokio::select! {
                biased;
                _ = serving.wait_for(Option::is_none) => return,
                address = server.accept(&listener) => address,
            };
            let Some(next) = server.rebind(listener, address).await else {
                return;
            };
            listener = next;
            info!("The browser viewer follows the chosen network");
        }
    }

    /// Stop serving the old address immediately. The next network may still
    /// be coming up, or the user may choose another while we wait.
    async fn rebind(&self, listener: TcpListener, address: SocketAddr) -> Option<TcpListener> {
        let IpAddr::V4(mut ip) = address.ip() else {
            return None;
        };
        drop(listener);
        let mut stop = self.context.serving.clone();
        let mut reported = false;
        loop {
            if !self.serving.send_if_modified(|served| {
                if served.is_none() {
                    return false;
                }
                *served = Some(ip);
                true
            }) {
                return None;
            }
            if let Ok(next) = TcpListener::bind((ip, address.port())).await {
                return Some(next);
            }
            if !reported {
                warn!("The browser viewer is off while its network is unavailable");
                reported = true;
            }
            tokio::select! {
                _ = stop.wait_for(Option::is_none) => return None,
                _ = tokio::time::sleep(CHOICE_CHECK) => {}
            }
            ip = listen_ip_now(&self.context.shared.listen_on.lock());
        }
    }

    /// Takes connections until the stream listens on another address, and
    /// returns that.
    async fn accept(self: &Arc<Self>, listener: &TcpListener) -> SocketAddr {
        let bound = listener.local_addr().ok();
        let mut check = tokio::time::interval(CHOICE_CHECK);
        let mut looked: Option<(ListenOn, Instant)> = None;
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((stream, from)) => self.serve(stream, from.ip()).await,
                    Err(error) => {
                        debug!(%error, "The browser viewer could not take a connection");
                        tokio::time::sleep(ACCEPT_RETRY).await;
                    }
                },
                now = check.tick() => {
                    let now = now.into_std();
                    let choice = self.context.shared.listen_on.lock().clone();
                    let known = looked.as_ref().is_some_and(|(last, at)| {
                        *last == choice && now.duration_since(*at) < NETWORK_CHECK
                    });
                    if known {
                        continue;
                    }
                    let ip = IpAddr::V4(listen_ip_now(&choice));
                    looked = Some((choice, now));
                    if let Some(bound) = bound.filter(|bound| bound.ip() != ip) {
                        return SocketAddr::new(ip, bound.port());
                    }
                }
            }
        }
    }

    /// Answers one connection, which carries one request.
    async fn serve(self: &Arc<Self>, stream: TcpStream, from: IpAddr) {
        let Some(mut place) = self.connections.admit(from).await else {
            return;
        };
        let Ok(local) = stream.local_addr() else {
            return;
        };
        let ends = Ends { from, local };
        let server = Arc::clone(self);
        tokio::spawn(async move {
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
            let mut serving = server.context.serving.clone();
            tokio::select! {
                _ = serving.wait_for(Option::is_none) => {}
                _ = place.wanted() => {}
                _ = tokio::time::timeout(REQUEST_LIMIT, connection) => {}
            }
        });
    }

    async fn answer(&self, request: Request<Incoming>, ends: Ends) -> Response<Full<Bytes>> {
        if !names_this_pc(host(request.headers()), ends.local, pc_name()) {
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

    fn places(&self, token: &[u8; 16], pass: &str) -> &Arc<Places> {
        if paired_before(token, pass) {
            &self.returning
        } else {
            &self.newcomers
        }
    }

    /// Answers a browser's WebRTC offer and starts its connection. It has a
    /// place among the waiting ones until it logs in.
    async fn offer(&self, request: Request<Incoming>, ends: Ends) -> Response<Full<Bytes>> {
        #[derive(Deserialize)]
        struct Offer {
            sdp: String,
            /// From an earlier login, if the page has one.
            #[serde(default)]
            pass: String,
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
        let Ok(Offer { sdp, pass }) = serde_json::from_slice(&body) else {
            return plain(StatusCode::BAD_REQUEST, "Expected an offer.");
        };
        if sdp.len() > MAX_SDP {
            return plain(StatusCode::PAYLOAD_TOO_LARGE, "The offer is too large.");
        }
        let IpAddr::V4(local) = ends.local.ip() else {
            return plain(StatusCode::BAD_REQUEST, "Connect over IPv4.");
        };
        let token = self.context.shared.pairing.lock().ack_token();
        let places = self.places(&token, &pass);
        let Some(place) = places.admit(ends.from).await else {
            return plain(StatusCode::SERVICE_UNAVAILABLE, "Try again in a moment.");
        };
        let (peer, answer) = match Peer::answer(&sdp, local) {
            Ok(answered) => answered,
            Err(OfferError::Malformed) => {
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
        tokio::spawn(session::run(peer, place, self.context.clone()));
        respond(StatusCode::OK, "application/json", answer.into())
    }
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

/// Whether `host` names this PC as the connection reached it: at `local`, the
/// address on the PC's end, or under the PC's own name.
fn names_this_pc(host: &str, local: SocketAddr, pc_name: Option<String>) -> bool {
    let (name, its_port) = match host.rsplit_once(':') {
        Some((name, its_port)) => (name, its_port.parse().ok()),
        None => (host, Some(80)),
    };
    if its_port != Some(local.port()) {
        return false;
    }
    name.parse::<Ipv4Addr>().is_ok_and(|ip| local.ip() == ip)
        || (local.ip().is_loopback() && name.eq_ignore_ascii_case("localhost"))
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

    #[tokio::test]
    async fn a_saved_browser_can_return_while_everyone_else_is_connecting() {
        let shared = crate::control::SharedControl::new(0, 1_000_000);
        let token = shared.pairing.lock().ack_token();
        let (serving, following) = watch::channel(Some(Ipv4Addr::LOCALHOST));
        let context = Context {
            shared,
            serving: following,
            views: tokio::runtime::Handle::current(),
            _running: tokio::sync::mpsc::channel(1).0,
        };
        let server = Server::new(context, Arc::new(serving));
        let login = super::super::login::Login {
            code: "123456".into(),
            width: 1024,
            height: 768,
            ..Default::default()
        };
        let saved = login.attempt(&token, 60).unwrap().keepsake(&token);
        let mut waiting = Vec::new();
        for n in 0..NEWCOMERS.0 {
            let from = IpAddr::from([192, 0, 2, 1 + n as u8]);
            let place = server.places(&token, "").admit(from).await.unwrap();
            assert!(place.hold(true));
            waiting.push(place);
        }
        let from = IpAddr::from([192, 0, 2, 30]);
        assert!(server.places(&token, "").admit(from).await.is_none());
        let returned = server
            .places(&token, saved["pass"].as_str().unwrap())
            .admit(from)
            .await
            .unwrap();
        assert!(returned.hold(true));
        assert!(waiting.iter().all(|place| place.hold(true)));
    }

    #[test]
    fn the_page_opens_at_the_pcs_own_address_and_name() {
        let named =
            |host: &str, ip: [u8; 4]| names_this_pc(host, (ip, 8787).into(), Some("DESK-1".into()));
        let network = [192, 0, 2, 10];
        for host in ["192.0.2.10:8787", "desk-1:8787", "Desk-1.local:8787"] {
            assert!(named(host, network), "{host}");
        }
        for host in ["127.0.0.1:8787", "LocalHost:8787", "desk-1:8787"] {
            assert!(named(host, [127, 0, 0, 1]), "{host}");
        }
        for host in [
            "",
            "192.0.2.10",
            "192.0.2.10:80",
            "192.0.2.11:8787",
            "127.0.0.1:8787",
            "localhost:8787",
            "192.0.2.10:8787:8787",
            "example.com:8787",
            "desk-1.example.com:8787",
            "xdesk-1.local:8787",
            ".local:8787",
            "192.0.2.10.example.com:8787",
            "[::1]:8787",
        ] {
            assert!(!named(host, network), "{host}");
        }
        assert!(!names_this_pc("desk-1:8787", (network, 8787).into(), None));
        assert!(names_this_pc("192.0.2.10", (network, 80).into(), None));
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

    /// Settings > Advanced > Listen on, changed while it runs.
    #[tokio::test(start_paused = true)]
    async fn the_page_moves_to_the_chosen_network() {
        let shared = crate::control::SharedControl::new(0, 15_000_000);
        let (serving, following) = watch::channel(Some(Ipv4Addr::UNSPECIFIED));
        let context = Context {
            shared: shared.clone(),
            serving: following,
            views: tokio::runtime::Handle::current(),
            _running: tokio::sync::mpsc::channel(1).0,
        };
        let server = Arc::new(Server::new(context, Arc::new(serving)));
        let everywhere = TcpListener::bind("0.0.0.0:0").await.unwrap();
        let port = everywhere.local_addr().unwrap().port();
        let accept = server.accept(&everywhere);
        assert!(tokio::time::timeout(NETWORK_CHECK * 3, accept)
            .await
            .is_err());
        // One that isn't connected leaves this PC only.
        let address = {
            let accept = server.accept(&everywhere);
            tokio::pin!(accept);
            assert!(tokio::time::timeout(CHOICE_CHECK, &mut accept)
                .await
                .is_err());
            let changed = tokio::time::Instant::now();
            *shared.listen_on.lock() = ListenOn::Adapter("unplugged".into());
            let address = accept.await;
            assert!(changed.elapsed() <= CHOICE_CHECK);
            address
        };
        assert_eq!(address, SocketAddr::from(([127, 0, 0, 1], port)));
        let here = server.rebind(everywhere, address).await.unwrap();
        assert_eq!(here.local_addr().unwrap(), address);

        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let target = taken.local_addr().unwrap();
        let retry = server.rebind(here, target);
        tokio::pin!(retry);
        assert!(tokio::time::timeout(CHOICE_CHECK, &mut retry)
            .await
            .is_err());
        drop(taken);
        let next = tokio::time::timeout(CHOICE_CHECK * 3, retry)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next.local_addr().unwrap(), target);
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
