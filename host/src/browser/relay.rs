//! The PC's outgoing requests to the page's origin. Pairing and reconnects
//! have independent listeners. Only the WebRTC peer lives on after setup.
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine};
use eternal_wire::v3::browser::{Host, Waiting};
use serde_json::{json, Value};
use tokio::sync::watch;

use super::door::{Door, Proof, ACCESS};
use super::limits::Places;
use super::peer::{now, OfferError, Peer};
use super::session::{self, Context, Serving};
use crate::pairing::{new_token, token_hex};

pub(super) fn origin() -> Option<String> {
    #[cfg(feature = "test-hooks")]
    let url = std::env::var("ETERNAL_BROWSER_ORIGIN").ok()?;
    #[cfg(not(feature = "test-hooks"))]
    let url = option_env!("ETERNAL_BROWSER_ORIGIN")?;
    parse_origin(url)
}

fn parse_origin(url: impl AsRef<str>) -> Option<String> {
    let uri = url.as_ref().parse::<hyper::Uri>().ok()?;
    let authority = uri.authority()?;
    (uri.scheme_str() == Some("https")
        && uri.path() == "/"
        && uri.query().is_none()
        && !authority.as_str().contains('@'))
    .then(|| format!("https://{authority}"))
}

pub(super) async fn run(origin: String, context: Context, serving: Arc<watch::Sender<Serving>>) {
    let door = context.shared.pairing.lock().browser_door();
    door.configure(origin.clone());
    for returning in [false, true] {
        tokio::spawn(listen(
            origin.clone(),
            context.clone(),
            door.clone(),
            returning,
        ));
    }
    let mut stop = context.serving;
    loop {
        tokio::select! {
            _ = stop.wait_for(Option::is_none) => break,
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        let ip = crate::network::listen_ip_now(&context.shared.listen_on.lock());
        serving.send_if_modified(|current| {
            if current.is_none() || *current == Some(ip) {
                return false;
            }
            *current = Some(ip);
            true
        });
        let pairing = context.shared.pairing.lock();
        door.pairing(pairing.token(), pairing.required);
    }
    door.set_enabled(false);
}

enum Step {
    Challenge(Host),
    Reply(Box<Waiting>, Proof),
}

#[derive(Default)]
struct Setup {
    steps: HashMap<String, (Instant, Step)>,
}

impl Setup {
    async fn respond(
        &mut self,
        room: &str,
        bytes: &[u8],
        door: &Door,
        places: &Arc<Places>,
        context: &Context,
    ) -> Result<Vec<u8>, u8> {
        let until = now() + Duration::from_secs(15);
        self.steps.retain(|_, (deadline, _)| *deadline > now());
        if bytes.len() == 16 {
            let host = Host::new(bytes).ok_or(0u8)?;
            let challenge = host.nonce().to_vec();
            self.steps
                .insert(room.into(), (until, Step::Challenge(host)));
            return Ok(challenge);
        }
        match self.steps.remove(room).ok_or(3u8)?.1 {
            Step::Challenge(host) => {
                let proof = door.proof(room)?;
                let Some((point, waiting)) = host.share(room, proof.secret.as_bytes(), bytes)
                else {
                    proof.failed();
                    return Err(1);
                };
                self.steps
                    .insert(room.into(), (until, Step::Reply(Box::new(waiting), proof)));
                Ok(point.to_vec())
            }
            Step::Reply(waiting, proof) => {
                let Some((sdp, reply)) = waiting.open(bytes) else {
                    proof.failed();
                    return Err(1);
                };
                let ip = local(
                    &context.serving,
                    crate::network::home_addresses,
                    default_switch(),
                )
                .await
                .ok_or(5u8)?;
                let place = places.admit(IpAddr::V4(ip)).await.ok_or(4u8)?;
                let (access, end) = proof.accept().ok_or(3u8)?;
                let (mut peer, answer) = Peer::answer(
                    std::str::from_utf8(&sdp).map_err(|_| 0u8)?,
                    ip,
                )
                .map_err(|err| match err {
                    OfferError::Malformed => 0u8,
                    OfferError::Io(error) => {
                        tracing::warn!(kind = ?error.kind(), "Browser connection unavailable");
                        5
                    }
                })?;
                let sealed = reply.seal(&answer).ok_or(5u8)?;
                peer.follow(end);
                tokio::spawn(ACCESS.scope(access, session::run(peer, place, context.clone())));
                Ok(sealed)
            }
        }
    }
}

/// An external Hyper-V switch can carry the PC's only LAN address. Limit
/// this fallback to the browser. Identity replies still list physical cards.
fn external_switch(cards: &[crate::network::Adapter], route: Option<IpAddr>) -> Option<Ipv4Addr> {
    let IpAddr::V4(ip) = route? else { return None };
    (ip.is_private()
        && cards.iter().any(|card| {
            card.up && card.kind == crate::network::Kind::Virtual && card.ipv4.contains(&ip)
        }))
    .then_some(ip)
}

async fn default_switch() -> Option<Ipv4Addr> {
    let read = tokio::task::spawn_blocking(|| {
        external_switch(&crate::network::listed()?, crate::network::default_route())
    });
    tokio::time::timeout(Duration::from_secs(1), read)
        .await
        .ok()?
        .ok()?
}

/// The first read starts a fresh listing when the cache is cold. Give the
/// network thread a moment and check for a new selection while it works.
async fn local(
    serving: &watch::Receiver<Serving>,
    home: impl Fn() -> Vec<Ipv4Addr>,
    fallback: impl std::future::Future<Output = Option<Ipv4Addr>>,
) -> Option<Ipv4Addr> {
    let until = now() + Duration::from_secs(2);
    loop {
        let ip = (*serving.borrow())?;
        if !ip.is_unspecified() {
            return Some(ip);
        }
        if let Some(ip) = home().first() {
            return Some(*ip);
        }
        if now() >= until {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The user may have picked an address or switched the viewer off
    // while Windows was reading the adapters.
    let switch = fallback.await;
    let current = (*serving.borrow())?;
    if current.is_unspecified() {
        switch
    } else {
        Some(current)
    }
}

async fn post(agent: &ureq::Agent, url: String, body: Value) -> Option<Value> {
    let agent = agent.clone();
    tokio::task::spawn_blocking(move || {
        let mut request = agent.post(&url);
        if body["hold"] == true {
            request = request
                .config()
                .timeout_global(Some(Duration::from_secs(30)))
                .build();
        }
        let mut response = request.send_json(body).ok()?;
        response
            .body_mut()
            .with_config()
            .limit(45000)
            .read_json()
            .ok()
    })
    .await
    .ok()
    .flatten()
}

async fn listen(origin: String, mut context: Context, door: Door, returning: bool) {
    let Ok(owner) = new_token() else { return };
    let owner = token_hex(&owner);
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(!cfg!(feature = "test-hooks") || !origin.starts_with("http://127.0.0.1:"))
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(6)))
        .build()
        .into();
    let mut setup = Setup::default();
    let places = Places::new(4, 4);
    let mut listening = false;
    loop {
        let rooms = door.rooms(returning);
        let stop = async {
            let _ = context.serving.wait_for(Option::is_none).await;
        };
        if rooms.is_empty() && !listening {
            tokio::select! {
                _ = stop => return,
                _ = tokio::time::sleep(Duration::from_millis(250)) => continue,
            }
        }
        let hold = returning && !rooms.is_empty();
        let asked = now();
        let url = format!("{origin}/v1/listen");
        let request = json!({"rooms":rooms,"owner":owner,"hold":hold});
        let response = post(&agent, url.clone(), request);
        let response = {
            tokio::pin!(response, stop);
            loop {
                tokio::select! {
                    _ = &mut stop => {
                        if hold {
                            post(&agent, url, json!({"rooms":[],"owner":owner})).await;
                        }
                        return;
                    }
                    answer = &mut response => break answer,
                    _ = tokio::time::sleep(Duration::from_millis(500)), if hold => {
                        if door.rooms(true) != rooms {
                            // Dropping a blocking HTTP future leaves its worker
                            // waiting. Unregister first so both calls finish.
                            post(&agent, url, json!({"rooms":[],"owner":owner})).await;
                            break response.await;
                        }
                    }
                }
            }
        };
        // An idle listener unregisters once, then stays quiet. Rooms also
        // expire on their own if the service cannot be reached.
        listening = !rooms.is_empty();
        if listening {
            door.reachable(returning, response.is_some());
        }
        let Some(msg) = response else {
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        };
        let (Some(room), Some(id), Some(data)) = (
            msg["room"].as_str(),
            msg["id"].as_str(),
            msg["data"].as_str(),
        ) else {
            // Leave at least half a second between empty polls.
            tokio::time::sleep_until((asked + Duration::from_millis(500)).into()).await;
            continue;
        };
        // A browser needs three short exchanges to connect.
        tokio::time::sleep_until((asked + Duration::from_millis(50)).into()).await;
        if !rooms.iter().any(|r| r == room) || crate::pairing::parse_token(id).is_none() {
            continue;
        }
        let Ok(bytes) = STANDARD.decode(data) else {
            continue;
        };
        let result = setup
            .respond(room, &bytes, &door, &places, &context)
            .await
            .unwrap_or_else(|code| vec![code]);
        let reply = json!({"id":id,"owner":owner,"data":STANDARD.encode(result)});
        post(&agent, format!("{origin}/v1/reply"), reply).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::SharedControl;
    use eternal_wire::v3::browser::Client;
    use tokio::sync::mpsc;

    #[test]
    fn the_packaged_page_has_one_https_origin() {
        let local = "https://localhost:39935";
        assert_eq!(parse_origin(local).as_deref(), Some(local));
        assert_eq!(
            parse_origin("https://example.org/").as_deref(),
            Some("https://example.org")
        );
        for url in [
            "http://example.org",
            "https://example.org/test",
            "https://example.org/?a",
            "https://name@example.org",
        ] {
            assert!(parse_origin(url).is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn automatic_can_use_an_external_switch_but_respects_a_new_choice() {
        use crate::network::{home_addresses_of, Adapter, Kind};
        let via = Ipv4Addr::new(192, 168, 12, 42);
        let mut cards = [Adapter {
            kind: Kind::Virtual,
            name: "vEthernet (External)".into(),
            up: true,
            gateway: true,
            ipv4: vec![via],
        }];
        let route = Some(IpAddr::V4(via));
        let auto = Some(Ipv4Addr::UNSPECIFIED);
        let (choice, current) = watch::channel(auto);
        let home = || home_addresses_of(&cards);
        assert!(home().is_empty());
        let fallback = async { external_switch(&cards, route) };
        assert_eq!(local(&current, home, fallback).await, Some(via));

        for picked in [Some(Ipv4Addr::LOCALHOST), None] {
            choice.send_replace(auto);
            let changed = async {
                choice.send_replace(picked);
                Some(via)
            };
            assert_eq!(local(&current, home, changed).await, picked);
        }
        assert_eq!(external_switch(&cards, None), None);
        assert_eq!(
            external_switch(&cards, Some(Ipv4Addr::LOCALHOST.into())),
            None
        );
        cards[0].up = false;
        assert_eq!(external_switch(&cards, route), None);
        cards[0].up = true;
        cards[0].kind = Kind::Vpn;
        assert_eq!(external_switch(&cards, route), None);
        cards[0].kind = Kind::Virtual;
        let public = Ipv4Addr::new(203, 0, 113, 7);
        cards[0].ipv4 = vec![public];
        assert_eq!(external_switch(&cards, Some(public.into())), None);
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_connection_waits_for_the_network_listing() {
        let (choice, current) = watch::channel(Some(Ipv4Addr::UNSPECIFIED));
        let address = Ipv4Addr::new(192, 0, 2, 1);
        let ready = now() + Duration::from_millis(70);
        let listing = || if now() < ready { vec![] } else { vec![address] };
        assert_eq!(
            local(&current, listing, std::future::ready(None)).await,
            Some(address)
        );
        assert!(local(&current, Vec::new, std::future::ready(None))
            .await
            .is_none());
        choice.send_replace(Some(Ipv4Addr::LOCALHOST));
        assert_eq!(
            local(&current, Vec::new, std::future::ready(None)).await,
            Some(Ipv4Addr::LOCALHOST)
        );
        choice.send_replace(None);
        assert!(local(&current, listing, std::future::ready(None))
            .await
            .is_none());
    }

    #[tokio::test]
    async fn the_page_and_pc_agree_on_the_description_before_the_session() {
        let shared = SharedControl::new(0, 1_000_000);
        let door = shared.pairing.lock().browser_door();
        door.configure("https://example.invalid".into());
        door.set_enabled(true);
        let invite = door.begin().unwrap();
        let room = &door.rooms(false)[0];
        let mut page = Client::new(room, invite.code.as_bytes());
        let (_stop, serving) = watch::channel(Some(Ipv4Addr::LOCALHOST));
        let context = Context {
            shared,
            serving,
            views: tokio::runtime::Handle::current(),
            _running: mpsc::channel(1).0,
        };
        let mut setup = Setup::default();
        let places = Places::new(1, 1);
        let challenge = setup
            .respond(room, &page.nonce(), &door, &places, &context)
            .await
            .unwrap();
        let point = page.share(&challenge).unwrap();
        let key = setup
            .respond(room, &point, &door, &places, &context)
            .await
            .unwrap();
        let mut rtc = str0m::Rtc::builder().build(now());
        let mut change = rtc.sdp_api();
        change.add_channel("session".into());
        let (offer, pending) = change.apply().unwrap();
        let sealed = page.offer(&key, offer.to_sdp_string().as_bytes()).unwrap();
        let reply = setup
            .respond(room, &sealed, &door, &places, &context)
            .await
            .unwrap();
        let answer = page.answer(&reply).unwrap();
        rtc.sdp_api()
            .accept_answer(pending, serde_json::from_slice(&answer).unwrap())
            .unwrap();
        assert!(door.invitation().is_none());
    }
}
