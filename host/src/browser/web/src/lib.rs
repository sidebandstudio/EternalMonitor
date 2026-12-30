//! The browser calls the same pairing code as the host.
use eternal_wire::v3::browser::Client;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Pairing(Client);

#[wasm_bindgen]
impl Pairing {
    #[wasm_bindgen(constructor)]
    pub fn new(room: &str, secret: &str) -> Self {
        Self(Client::new(room, secret.as_bytes()))
    }

    pub fn start(&self) -> Vec<u8> {
        self.0.nonce().to_vec()
    }

    pub fn share(&mut self, challenge: &[u8]) -> Option<Vec<u8>> {
        self.0.share(challenge).map(|point| point.to_vec())
    }

    pub fn offer(&mut self, point: &[u8], sdp: &str) -> Option<Vec<u8>> {
        self.0.offer(point, sdp.as_bytes())
    }

    pub fn answer(&mut self, sealed: &[u8]) -> Option<Vec<u8>> {
        self.0.answer(sealed)
    }
}
