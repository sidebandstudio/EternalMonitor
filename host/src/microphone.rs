//! iPad microphone over the same sealed v3 connection as the screen.
//! Only the audio worker touches PortAudio. Never block the transport on a
//! sound driver or let old samples spill into a new session.
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eternal_wire::microphone::{self as wire, Message};
use eternal_wire::v2::control::FEATURE_MICROPHONE;
use parking_lot::{Condvar, Mutex};

use crate::control::SharedControl;
use crate::mic_output::MicOutput;

#[derive(Default)]
pub(crate) struct Receiver {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    session: Option<u32>,
    paused: bool,
    muted: bool,
    failed: bool,
    last_offer: Option<Instant>,
    sequence: Option<u32>,
    last_audio: Option<Instant>,
    worker: bool,
    epoch: u64,
    live: bool,
    meter: Option<(Instant, crate::mic_output::Meter)>,
    frames: VecDeque<(Instant, Vec<u8>)>,
}

impl State {
    fn stop(&mut self) {
        if self.live {
            tracing::info!("iPad microphone stopped");
        }
        self.live = false;
        self.meter = None;
        self.last_audio = None;
        self.frames.clear();
        self.epoch = self.epoch.wrapping_add(1);
    }

    fn follow(&mut self, session: Option<u32>, now: Instant) -> Option<[u8; 2]> {
        if self.session != session {
            self.stop();
            self.session = session;
            self.sequence = None;
            self.last_offer = None;
            self.failed = false;
        }
        session?;
        if self
            .last_audio
            .is_some_and(|t| now.duration_since(t) > Duration::from_secs(1))
        {
            self.stop();
        }
        if self
            .last_offer
            .is_some_and(|t| now.duration_since(t) < Duration::from_millis(800))
        {
            return None;
        }
        self.last_offer = Some(now);
        Some(wire::offer(!self.paused && !self.failed))
    }

    fn accept(&mut self, id: u32, message: Message<'_>, now: Instant) -> bool {
        if self.session != Some(id) || self.paused || self.failed {
            return false;
        }
        let Message::Samples(seq, pcm) = message else {
            self.stop();
            return false;
        };
        if self
            .sequence
            .is_some_and(|old| seq.wrapping_sub(old) as i32 <= 0)
        {
            return false;
        }
        self.sequence = Some(seq);
        // Advance the sequence even while muted. A delayed copy must not
        // be playable when local output is enabled again.
        if self.muted {
            return false;
        }
        self.last_audio = Some(now);
        if self.frames.len() == 16 {
            self.frames.pop_front();
        }
        self.frames.push_back((now, pcm.to_vec()));
        true
    }
}

/// Polled on the transport's liveness tick. No offer to an older, unsealed,
/// buttons-only or held session. Camera rights alone never start capture.
pub(crate) fn follow(shared: &SharedControl) {
    let id = {
        let session = shared.session.lock();
        session.v3_session_id().filter(|_| {
            !shared.tablet_mode
                && !session.on_hold()
                && !session.only_deck()
                && session
                    .client_info()
                    .is_some_and(|info| info.feature_caps & FEATURE_MICROPHONE != 0)
        })
    };
    let route = id
        .filter(|_| shared.capture_block.lock().is_none())
        .and_then(|id| crate::transport::camera::way(shared, id).map(|(_, send)| (id, send)));
    let offer = shared
        .microphone
        .state
        .lock()
        .follow(route.as_ref().map(|r| r.0), Instant::now());
    if let (Some((_, send)), Some(body)) = (route, offer) {
        send(wire::OFFER, &body);
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Status {
    Ready,
    Muted,
    Live,
    Paused,
    Failed,
}

impl Receiver {
    pub(crate) fn meter(&self) -> Option<crate::mic_output::Meter> {
        self.state
            .lock()
            .meter
            .filter(|(at, _)| at.elapsed() < Duration::from_millis(600))
            .map(|(_, m)| m)
    }

    pub(crate) fn status(&self) -> Option<Status> {
        let s = self.state.lock();
        s.session?;
        Some(if s.failed {
            Status::Failed
        } else if s.paused {
            Status::Paused
        } else if s.muted {
            Status::Muted
        } else if s.live {
            Status::Live
        } else {
            Status::Ready
        })
    }

    /// Local only. Leave the paired iPad's permission and transport
    /// untouched. Keep the mute across reconnects until explicitly released.
    pub(crate) fn toggle_mute(&self) {
        let mut s = self.state.lock();
        if s.session.is_none() || s.paused || s.failed || !(s.live || s.muted) {
            return;
        }
        s.stop();
        s.muted = !s.muted;
        self.wake.notify_one();
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        let mut s = self.state.lock();
        s.stop();
        s.paused = paused;
        s.failed = false;
        s.last_offer = None;
        self.wake.notify_one();
    }

    pub(crate) fn hear(self: &Arc<Self>, id: u32, kind: u8, body: &[u8]) {
        let Some(message) = wire::parse(kind, body) else {
            return;
        };
        let mut s = self.state.lock();
        let accepted = s.accept(id, message, Instant::now());
        self.wake.notify_one();
        if !accepted || s.worker {
            return;
        }
        let receiver = self.clone();
        s.worker = true;
        if std::thread::Builder::new()
            .name("ipad-microphone".into())
            .spawn(move || receiver.run())
            .is_err()
        {
            s.worker = false;
            s.stop();
            s.failed = true;
            s.last_offer = None;
        }
    }

    fn run(&self) {
        let mut output = None;
        let mut epoch = 0;
        loop {
            let mut s = self.state.lock();
            if epoch != s.epoch {
                epoch = s.epoch;
                drop(s);
                output = None;
                continue;
            }
            let Some((at, pcm)) = s.frames.pop_front() else {
                if s.last_audio
                    .is_none_or(|at| at.elapsed() > Duration::from_secs(1))
                {
                    s.stop();
                    drop(s);
                    drop(output.take());
                    let mut s = self.state.lock();
                    if !s.frames.is_empty() {
                        continue;
                    }
                    s.worker = false;
                    return;
                }
                self.wake.wait_for(&mut s, Duration::from_millis(100));
                continue;
            };
            drop(s);
            if at.elapsed() > Duration::from_millis(80) {
                continue;
            }
            let result = (|| {
                if output.is_none() {
                    output = Some(MicOutput::open()?);
                }
                if self.state.lock().epoch != epoch || at.elapsed() > Duration::from_millis(80) {
                    return Ok(false);
                }
                output.as_mut().unwrap().push(&pcm)?;
                Ok::<_, String>(true)
            })();
            let mut s = self.state.lock();
            if s.epoch != epoch {
                continue;
            }
            match result {
                Ok(sent) => {
                    if sent && !s.live {
                        tracing::info!("iPad microphone receiving on private screen");
                    }
                    if sent {
                        s.meter = output.as_ref().map(|sink| (Instant::now(), sink.meter));
                    }
                    s.live |= sent;
                }
                Err(error) => {
                    tracing::warn!(%error, "iPad microphone output unavailable");
                    s.stop();
                    s.failed = true;
                    s.last_offer = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_mute_flushes_audio_and_keeps_consent_separate() {
        let rx = Receiver::default();
        let now = Instant::now();
        let samples = |n| Message::Samples(n, &[0; 882]);
        let before = {
            let mut s = rx.state.lock();
            s.follow(Some(7), now);
            assert!(s.accept(7, samples(1), now));
            s.live = true;
            s.epoch
        };
        rx.toggle_mute();
        assert!(matches!(rx.status(), Some(Status::Muted)));
        {
            let mut s = rx.state.lock();
            assert_ne!(before, s.epoch);
            assert!(!s.accept(7, samples(2), now));
            assert!(s.frames.is_empty());
            assert_eq!(
                s.follow(Some(7), now + Duration::from_secs(2)),
                Some([1, 1])
            );
        }
        rx.toggle_mute();
        {
            let mut s = rx.state.lock();
            assert!(!s.accept(7, samples(2), now));
            assert!(s.accept(7, samples(3), now));
            s.live = true;
        }
        rx.toggle_mute();
        rx.state.lock().follow(Some(8), now);
        assert!(matches!(rx.status(), Some(Status::Muted)));
        rx.set_paused(true);
        rx.toggle_mute();
        assert!(matches!(rx.status(), Some(Status::Paused)));
        rx.set_paused(false);
        assert!(matches!(rx.status(), Some(Status::Muted)));
        assert!(!rx.state.lock().accept(8, samples(1), now));
    }

    #[test]
    fn microphone_session_switch_and_mute() {
        let rx = Receiver::default();
        let now = Instant::now();
        let packet = Message::Samples(1, &[0; 882]);
        assert!(!rx.state.lock().accept(7, packet, now));
        {
            let mut s = rx.state.lock();
            assert_eq!(s.follow(Some(7), now), Some([1, 1]));
            assert_eq!(s.follow(Some(7), now), None);
            for n in 0..25 {
                assert!(s.accept(7, Message::Samples(n, &[0; 882]), now));
            }
            assert_eq!(s.frames.len(), 16);
            assert!(!s.accept(7, Message::Samples(3, &[0; 882]), now));
            assert!(!s.accept(8, Message::Stop, now));
            assert_eq!(s.frames.len(), 16);
            assert_eq!(s.follow(Some(8), now), Some([1, 1]));
            assert!(s.frames.is_empty());
            assert!(!s.accept(7, Message::Samples(25, &[0; 882]), now));
            assert!(s.accept(8, Message::Samples(0, &[0; 882]), now));
        }
        rx.set_paused(true);
        let mut s = rx.state.lock();
        assert!(s.frames.is_empty());
        assert_eq!(s.follow(Some(8), now), Some([1, 0]));
        assert!(!s.accept(8, Message::Samples(1, &[0; 882]), now));
        assert_eq!(s.follow(None, now), None);
    }

    #[test]
    fn microphone_expires_and_stops() {
        let mut s = State::default();
        let now = Instant::now();
        s.follow(Some(1), now);
        for n in [u32::MAX, 0, 1] {
            assert!(s.accept(1, Message::Samples(n, &[0; 882]), now));
        }
        s.follow(Some(1), now + Duration::from_secs(2));
        assert!(s.frames.is_empty());
        assert!(s.accept(1, Message::Samples(2, &[0; 882]), now));
        s.accept(1, Message::Stop, now);
        assert!(s.frames.is_empty());
    }
}
