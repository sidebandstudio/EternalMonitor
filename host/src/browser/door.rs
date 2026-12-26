//! The PC's invitation and the lifetime of a hosted browser connection.
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tokio::sync::watch;

use super::login::{Login, Refusal};
use super::peer::now;
use crate::pairing::{new_token, random_code, token_hex};

const LIFETIME: Duration = Duration::from_secs(180);
const TRIES: u8 = 4;

pub struct Invitation {
    pub code: String,
    pub address: String,
    pub qr: String,
    pub remaining: Duration,
}

struct Card {
    room: String,
    code: String,
    until: Instant,
    next: Instant,
    tries: u8,
}

struct View {
    name: String,
    end: watch::Sender<bool>,
}

#[derive(Default)]
struct State {
    enabled: bool,
    origin: Option<String>,
    token: [u8; 16],
    card: Option<Card>,
    view: Option<View>,
    generation: u64,
}

impl State {
    fn disconnect(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(view) = self.view.take() {
            view.end.send_replace(true);
        }
    }

    fn card(&mut self, at: Instant) -> Option<&mut Card> {
        if self.card.as_ref().is_some_and(|card| at >= card.until) {
            self.card = None;
        }
        self.card.as_mut()
    }

    fn status(&self) -> &'static str {
        if !self.enabled {
            "off"
        } else if self.token == [0; 16] {
            "pairing_off"
        } else if self.origin.is_none() {
            "unavailable"
        } else {
            "ready"
        }
    }
}

#[derive(Clone, Default)]
pub struct Door(Arc<Mutex<State>>);

impl Door {
    pub(crate) fn pairing(&self, token: [u8; 16]) {
        let mut state = self.0.lock();
        if state.token != token {
            state.disconnect();
            state.card = None;
            state.token = token;
        }
    }

    pub(super) fn configure(&self, origin: String) {
        self.0.lock().origin = Some(origin);
    }

    pub fn set_enabled(&self, enabled: bool) {
        let mut state = self.0.lock();
        state.enabled = enabled;
        if !enabled {
            state.card = None;
            state.disconnect();
        }
    }

    pub fn status(&self) -> &'static str {
        self.0.lock().status()
    }

    pub fn begin(&self) -> Result<Invitation, &'static str> {
        let at = now();
        let mut state = self.0.lock();
        if state.status() != "ready" {
            return Err(state.status());
        }
        let room = token_hex(&new_token().map_err(|_| "unavailable")?)[..8].to_owned();
        let code = format!("{:06}", random_code(0).map_err(|_| "unavailable")?);
        state.card = Some(Card {
            room,
            code,
            until: at + LIFETIME,
            next: at,
            tries: 0,
        });
        drop(state);
        self.invitation().ok_or("unavailable")
    }

    pub fn invitation(&self) -> Option<Invitation> {
        let at = now();
        let mut state = self.0.lock();
        let origin = state.origin.clone()?;
        let card = state.card(at)?;
        let address = format!("{origin}/#{}", card.room);
        Some(Invitation {
            qr: format!("{address}.{}", card.code),
            address,
            code: card.code.clone(),
            remaining: card.until.saturating_duration_since(at),
        })
    }

    pub fn cancel(&self) {
        self.0.lock().card = None;
    }

    pub fn disconnect(&self) {
        self.0.lock().disconnect();
    }

    pub fn connected(&self) -> Option<String> {
        let state = self.0.lock();
        state
            .view
            .as_ref()
            .filter(|view| !view.end.is_closed())
            .map(|view| view.name.clone())
    }

    pub(super) fn rooms(&self, returning: bool) -> Vec<String> {
        let mut state = self.0.lock();
        if state.status() != "ready" || returning {
            return vec![];
        }
        state
            .card(now())
            .map(|card| vec![card.room.clone()])
            .unwrap_or_default()
    }

    pub(super) fn proof(&self, room: &str) -> Result<Proof, u8> {
        let at = now();
        let mut state = self.0.lock();
        let generation = state.generation;
        let token = state.token;
        let card = state.card(at).filter(|card| card.room == room).ok_or(3)?;
        if at < card.next {
            return Err(2);
        }
        if card.tries >= TRIES {
            state.card = None;
            return Err(3);
        }
        card.tries += 1;
        card.next = at + Duration::from_secs(1 << (card.tries - 1));
        Ok(Proof {
            door: self.clone(),
            room: room.into(),
            secret: card.code.clone(),
            token,
            generation,
            id: new_token().map_err(|_| 5u8)?,
        })
    }
}

pub(super) struct Proof {
    door: Door,
    room: String,
    pub secret: String,
    token: [u8; 16],
    generation: u64,
    id: [u8; 16],
}

impl Proof {
    pub fn failed(&self) {
        let mut state = self.door.0.lock();
        if state
            .card(now())
            .is_some_and(|card| card.room == self.room && card.tries >= TRIES)
        {
            state.card = None;
        }
    }

    pub fn accept(self) -> Option<(Access, watch::Receiver<bool>)> {
        let mut state = self.door.0.lock();
        if state.generation != self.generation || state.card(now())?.room != self.room {
            return None;
        }
        state.card = None;
        drop(state);
        let (end, closed) = watch::channel(false);
        Some((
            Access {
                proof: self,
                end,
                details: Mutex::default(),
            },
            closed,
        ))
    }
}

// The existing session task reads the verified identity only during login.
// The view it starts keeps only its own close notification.
tokio::task_local! {
    pub(super) static ACCESS: Access;
}

pub(super) struct Access {
    proof: Proof,
    end: watch::Sender<bool>,
    details: Mutex<Option<(String, bool)>>,
}

impl Access {
    pub fn identity(&self, login: &Login, token: &[u8; 16]) -> Result<[u8; 16], Refusal> {
        let proof = &self.proof;
        if proof.token != *token || proof.door.0.lock().generation != proof.generation {
            return Err(Refusal::SavedExpired);
        }
        *self.details.lock() = Some((login.name(), login.remember));
        Ok(proof.id)
    }

    pub fn ready(&self) -> serde_json::Value {
        let result = self.finish();
        match result {
            Ok(saved) => serde_json::json!({"ready":true, "saved":saved}),
            Err(reason) => {
                self.end.send_replace(true);
                serde_json::json!({"error":reason})
            }
        }
    }

    fn finish(&self) -> Result<serde_json::Value, &'static str> {
        let (name, _remember) = self.details.lock().take().ok_or("bad_request")?;
        let proof = &self.proof;
        let mut state = proof.door.0.lock();
        if state.generation != proof.generation {
            return Err("pairing_changed");
        }
        state.view = Some(View {
            name,
            end: self.end.clone(),
        });
        Ok(serde_json::Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn enabled() -> Door {
        let door = Door::default();
        assert_eq!(door.status(), "off");
        door.configure("https://example.invalid".into());
        door.set_enabled(true);
        assert_eq!(door.status(), "pairing_off");
        door.pairing([1; 16]);
        door
    }

    #[tokio::test(start_paused = true)]
    async fn a_card_can_be_used_once_and_only_while_open() {
        let door = enabled();
        let card = door.begin().unwrap();
        assert_eq!(card.code.len(), 6);
        assert!(!card.address.contains(&format!(".{}", card.code)));
        let room = &door.rooms(false)[0];
        let proof = door.proof(room).unwrap();
        door.cancel();
        assert!(proof.accept().is_none());
        door.begin().unwrap();
        let room = &door.rooms(false)[0];
        let proof = door.proof(room).unwrap();
        tokio::time::advance(LIFETIME).await;
        assert!(proof.accept().is_none());
        assert!(door.invitation().is_none());
        door.begin().unwrap();
        let room = &door.rooms(false)[0];
        door.proof(room).unwrap().accept().unwrap();
        assert!(door.proof(room).is_err());
        assert!(door.invitation().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn each_attempt_waits_and_a_new_card_starts_fresh() {
        let door = enabled();
        door.begin().unwrap();
        let room = &door.rooms(false)[0];
        for i in 0..TRIES {
            door.proof(room).unwrap().failed();
            assert!(door.proof(room).is_err());
            tokio::time::advance(Duration::from_secs(1 << i)).await;
        }
        assert!(door.invitation().is_none());
        door.begin().unwrap();
        assert!(door.proof(&door.rooms(false)[0]).is_ok());
    }
}
