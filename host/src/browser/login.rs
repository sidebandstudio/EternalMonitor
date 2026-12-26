//! The browser's preferences and the host's session request.

use eternal_wire::v2::control::{
    Hello2, HelloStatus, CAP_DECODE_H264, FEATURE_CHECKS_UPDATES, FEATURE_POWER_BYE,
    FEATURE_STANDBY_STATUS, FEATURE_WANTS_AUDIO, FEATURE_WANTS_INPUT,
};
use serde::Deserialize;
use subtle::ConstantTimeEq;

use crate::pairing::{parse_token, token_hex};

/// The name a browser's session shows on the PC.
pub(super) const DEVICE_NAME: &str = "Browser";
const NO_TOKEN: [u8; 16] = [0; 16];
const CREDENTIAL_CONTEXT: &[u8] = b"EternalMonitor browser pairing v1";
const PASS_CONTEXT: &[u8] = b"EternalMonitor browser pass v1";

/// The page's first message. It has no `Debug`, so no log can show it.
#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub(super) struct Login {
    /// The six digits the PC shows, or `saved` from an earlier login.
    pub code: String,
    pub browser: String,
    pub os: String,
    pub saved: String,
    pub remember: bool,
    pub input: bool,
    pub audio: bool,
    /// The browser's screen, in pixels, for the second screen's modes.
    pub width: u16,
    pub height: u16,
}

/// Why a browser isn't let in. The page has the words for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal {
    BadRequest,
    WrongCode,
    SavedExpired,
    /// A browser is let in only by pairing, also to watch.
    PairingOff,
    /// It plays none of the video the PC can send.
    Unsupported,
    RateLimited,
    Busy,
    Stopped,
    Restarting,
    Failed,
    NoAnswer,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::BadRequest => "bad_request",
            Self::WrongCode => "wrong_code",
            Self::SavedExpired => "saved_expired",
            Self::PairingOff => "pairing_off",
            Self::Unsupported => "unsupported",
            Self::RateLimited => "rate_limited",
            Self::Busy => "busy",
            Self::Stopped => "stopped",
            Self::Restarting => "restarting",
            Self::Failed => "failed",
            Self::NoAnswer => "no_answer",
        }
    }

    pub fn from_status(status: HelloStatus) -> Self {
        match status {
            HelloStatus::Unauthorized => Self::WrongCode,
            HelloStatus::RateLimited => Self::RateLimited,
            HelloStatus::Busy => Self::Busy,
            HelloStatus::Stopped => Self::Stopped,
            HelloStatus::Restarting => Self::Restarting,
            // The page comes with this host, and is never a graphics tablet.
            HelloStatus::VersionUnsupported
            | HelloStatus::TabletNeedsInput
            | HelloStatus::Failed
            | HelloStatus::Error => Self::Failed,
            HelloStatus::Ok => Self::NoAnswer,
        }
    }
}

/// A login the session can be asked about.
pub(super) struct Attempt {
    pub hello: Hello2,
    /// This browser's identity, which its credential carries.
    id: [u8; 16],
}

impl Login {
    pub fn name(&self) -> String {
        let browser = match self.browser.as_str() {
            name @ ("Chrome" | "Firefox" | "Safari" | "Edge") => name,
            _ => DEVICE_NAME,
        };
        match self.os.as_str() {
            os @ ("Windows" | "macOS" | "ChromeOS" | "Android" | "iOS" | "Linux") => {
                format!("{browser} on {os}")
            }
            _ => browser.into(),
        }
    }

    /// `token` is the PC's pairing token, zero while pairing is off. Whether
    /// the browser gets in is up to the session, which asks again.
    pub fn attempt(&self, token: &[u8; 16], fps: u32) -> Result<Attempt, Refusal> {
        if *token == NO_TOKEN {
            return Err(Refusal::PairingOff);
        }
        if ![self.width, self.height]
            .iter()
            .all(|side| (320..=8192).contains(side))
        {
            return Err(Refusal::BadRequest);
        }
        let mut nonce = [0; 4];
        let mut id = [0; 16];
        if getrandom::fill(&mut nonce).is_err() || getrandom::fill(&mut id).is_err() {
            return Err(Refusal::Failed);
        }
        let (auth_token, pairing_code) = if let Ok(result) =
            super::door::ACCESS.try_with(|access| access.identity(self, token))
        {
            id = result?;
            (*token, 0)
        } else if !self.saved.is_empty() {
            id = signed_id(CREDENTIAL_CONTEXT, token, &self.saved).ok_or(Refusal::SavedExpired)?;
            (*token, 0)
        } else {
            (NO_TOKEN, code(&self.code).ok_or(Refusal::WrongCode)?)
        };
        let device_id = u64::from_le_bytes(id[..8].try_into().expect("eight bytes"));
        Ok(Attempt {
            id,
            hello: Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: u32::from_ne_bytes(nonce),
                listen_port: 0,
                // What every browser plays: the encoder leaves HEVC for it.
                decoder_caps: CAP_DECODE_H264,
                // The page comes from this copy of the app, so it knows all
                // that this host says.
                feature_caps: FEATURE_STANDBY_STATUS
                    | FEATURE_CHECKS_UPDATES
                    | FEATURE_POWER_BYE
                    | if self.input { FEATURE_WANTS_INPUT } else { 0 }
                    | if self.audio { FEATURE_WANTS_AUDIO } else { 0 },
                screen_px_w: self.width,
                screen_px_h: self.height,
                screen_pt_w: self.width,
                screen_pt_h: self.height,
                refresh_hz: fps.clamp(1, 255) as u8,
                device_name: self.name(),
                device_id: device_id.max(1),
                preferred_fps: 0,
                auth_token,
                pairing_code,
            },
        })
    }
}

impl Attempt {
    /// What this browser keeps to come back with, made with the token it was
    /// just let in by.
    pub fn keepsake(&self, granted: &[u8; 16]) -> serde_json::Value {
        if super::door::ACCESS.try_with(|_| ()).is_ok() {
            return serde_json::Value::Null;
        }
        serde_json::json!({
            "credential": signed(CREDENTIAL_CONTEXT, granted, &self.id),
            "pass": signed(PASS_CONTEXT, granted, &self.id),
        })
    }
}

#[cfg(feature = "test-hooks")]
pub(super) fn paired_before(token: &[u8; 16], pass: &str) -> bool {
    signed_id(PASS_CONTEXT, token, pass).is_some()
}

/// The digits as typed: six, and never all zeros.
fn code(digits: &str) -> Option<u32> {
    if digits.len() != 6 || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|code| *code != 0)
}

/// `id` and a proof that this PC's token made it for `context`, both in hex.
fn signed(context: &[u8], token: &[u8; 16], id: &[u8; 16]) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, token);
    let mut proof = ring::hmac::Context::with_key(&key);
    proof.update(context);
    proof.update(id);
    let proof: [u8; 16] = proof.sign().as_ref()[..16]
        .try_into()
        .expect("SHA-256 is 32 bytes");
    token_hex(id) + &token_hex(&proof)
}

/// The identity in one of those, if this token made it for `context`.
fn signed_id(context: &[u8], token: &[u8; 16], text: &str) -> Option<[u8; 16]> {
    let id = parse_token(text.get(..32)?)?;
    let expected = signed(context, token, &id);
    let same = *token != NO_TOKEN && bool::from(expected.as_bytes().ct_eq(text.as_bytes()));
    same.then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: [u8; 16] = [1; 16];

    fn login(code: &str) -> Login {
        Login {
            code: code.into(),
            width: 1024,
            height: 768,
            ..Login::default()
        }
    }

    fn refused(login: &Login, token: &[u8; 16]) -> Option<Refusal> {
        login.attempt(token, 60).err()
    }

    fn kept(keepsake: &serde_json::Value, part: &str) -> String {
        keepsake[part].as_str().unwrap().into()
    }

    #[test]
    fn what_a_browser_keeps_lasts_as_long_as_the_pcs_token() {
        let saved = signed(CREDENTIAL_CONTEXT, &TOKEN, &[3; 16]);
        assert_eq!(saved.len(), 64);
        assert!(!saved.contains(&token_hex(&TOKEN)));
        let id = |token: &[u8; 16], text: &str| signed_id(CREDENTIAL_CONTEXT, token, text);
        assert_eq!(id(&TOKEN, &saved), Some([3; 16]));
        assert_eq!(id(&[2; 16], &saved), None);
        assert_eq!(
            id(&NO_TOKEN, &signed(CREDENTIAL_CONTEXT, &NO_TOKEN, &[3; 16])),
            None
        );
        assert_eq!(id(&TOKEN, &saved[..32]), None);
        assert_eq!(id(&TOKEN, &saved.to_uppercase()), None);
        assert_eq!(id(&TOKEN, "é".repeat(32).as_str()), None);
        assert_eq!(id(&TOKEN, ""), None);
    }

    #[test]
    fn a_code_pairs_and_the_credential_keeps_its_identity() {
        let paired = login("012345").attempt(&TOKEN, 60).unwrap();
        assert_eq!(paired.hello.pairing_code, 12_345);
        assert_eq!(paired.hello.auth_token, NO_TOKEN);
        let keepsake = paired.keepsake(&TOKEN);
        let saved = kept(&keepsake, "credential");

        let again = Login {
            saved: saved.clone(),
            ..login("")
        }
        .attempt(&TOKEN, 60)
        .unwrap();
        assert_eq!(again.hello.device_id, paired.hello.device_id);
        assert_eq!(again.hello.auth_token, TOKEN);
        assert_eq!(again.hello.pairing_code, 0);
        assert_ne!(again.hello.client_nonce, paired.hello.client_nonce);
        assert_eq!(again.keepsake(&TOKEN), keepsake);

        let expired = Login { saved, ..login("") };
        assert_eq!(refused(&expired, &[2; 16]), Some(Refusal::SavedExpired));
    }

    /// The page shows the pass before the connection is encrypted.
    #[test]
    fn a_pass_is_no_credential() {
        let keepsake = login("123456")
            .attempt(&TOKEN, 60)
            .unwrap()
            .keepsake(&TOKEN);
        let (saved, pass) = (kept(&keepsake, "credential"), kept(&keepsake, "pass"));
        assert!(paired_before(&TOKEN, &pass));
        assert!(!paired_before(&TOKEN, &saved));
        assert!(!paired_before(&[2; 16], &pass));
        assert!(!paired_before(&NO_TOKEN, &pass));
        assert!(!paired_before(&TOKEN, ""));
        let with_pass = Login {
            saved: pass,
            ..login("")
        };
        assert_eq!(refused(&with_pass, &TOKEN), Some(Refusal::SavedExpired));
    }

    #[test]
    fn only_six_digits_are_a_code() {
        for wrong in [
            "",
            "12345",
            "1234567",
            "000000",
            "+12345",
            "12 456",
            "１２３４５６",
        ] {
            assert_eq!(refused(&login(wrong), &TOKEN), Some(Refusal::WrongCode));
        }
    }

    #[test]
    fn a_login_asks_for_what_the_page_wants_and_needs_pairing_on() {
        for (input, audio) in [(false, false), (true, false), (false, true)] {
            let login = Login {
                input,
                audio,
                ..login("123456")
            };
            assert_eq!(refused(&login, &NO_TOKEN), Some(Refusal::PairingOff));
            let caps = login.attempt(&TOKEN, 60).unwrap().hello.feature_caps;
            assert_eq!(caps & FEATURE_WANTS_INPUT != 0, input);
            assert_eq!(caps & FEATURE_WANTS_AUDIO != 0, audio);
        }
    }

    #[test]
    fn the_session_hears_of_an_h264_client_of_this_version() {
        let hello = login("123456").attempt(&TOKEN, 1000).unwrap().hello;
        assert_eq!(hello.decoder_caps, CAP_DECODE_H264);
        assert!(!crate::updates::ipad_app_out_of_date(hello.feature_caps));
        assert_eq!(hello.refresh_hz, 255);
        for size in [(319, 768), (1024, 8193), (0, 0)] {
            let login = Login {
                width: size.0,
                height: size.1,
                ..login("123456")
            };
            assert_eq!(refused(&login, &TOKEN), Some(Refusal::BadRequest));
        }
    }
}
