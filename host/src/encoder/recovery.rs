//! Trying the card again after an error on a running session. Opening the
//! encoder is not enough: some drivers fail on the first picture instead.
use super::*;

const WAITS: [Duration; 3] = [
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(90),
];

#[derive(Default)]
pub(super) struct CardRecovery {
    failed: Option<Instant>,
    attempts: usize,
    returned: Option<Instant>,
    trial: Option<Trial>,
}

struct Trial {
    state: EncoderState,
    reopen: Reopening,
    started: Instant,
}

impl CardRecovery {
    pub(super) fn discard_trial(&mut self) {
        self.trial = None;
    }

    pub(super) fn waiting(&self) -> bool {
        self.failed.is_some()
    }

    pub(super) fn failed(&mut self, now: Instant) {
        if self
            .returned
            .take()
            .is_some_and(|at| now.saturating_duration_since(at) < WAITS[1])
        {
            // Avoid alternating between encoders on a card that opens,
            // delivers a few pictures and stops again.
            self.attempts = WAITS.len();
        }
        self.failed = Some(now);
        self.trial = None;
    }

    /// Keep the processor running until a background reopen is due.
    /// Re-evaluate the codec each frame: a new viewer may only take H.264.
    pub(super) fn due(
        &mut self,
        now: Instant,
        preferred: &str,
        streaming: bool,
        background: &mut Option<Behind>,
        lane_clear: bool,
    ) -> bool {
        let Some(at) = self.failed else { return true };
        if background
            .as_ref()
            .is_some_and(|b| !streaming || b.open.encoder() != preferred)
        {
            *background = None;
            self.failed(now);
            return false;
        }
        if self
            .trial
            .as_ref()
            .is_some_and(|t| !streaming || t.reopen.encoder != preferred)
        {
            self.failed(now);
            return false;
        }
        streaming
            && lane_clear
            && preferred != "libx264"
            && self.trial.is_none()
            && background.is_none()
            && WAITS
                .get(self.attempts)
                .is_some_and(|wait| now.saturating_duration_since(at) >= *wait)
    }

    pub(super) fn starting(&mut self, name: &str) {
        if self.waiting() && name != "libx264" {
            self.attempts += 1;
            info!(
                encoder = name,
                attempt = self.attempts,
                "Trying the graphics encoder again"
            );
        }
    }

    /// The normal reopen path hands over the trial only once its first
    /// keyframe is in the packet. Until then the software session takes
    /// this capture as usual, including when the card buffers a frame.
    pub(super) fn picture(
        &mut self,
        reopened: Option<(OpenSessionResult, Reopening)>,
        frame: &RawFrame,
        now: Instant,
    ) -> Option<(OpenSessionResult, Reopening)> {
        if let Some((result, reopen)) = reopened {
            if reopen.encoder == "libx264" {
                return Some((result, reopen));
            }
            match result {
                Ok(state) => {
                    self.trial = Some(Trial {
                        state,
                        reopen,
                        started: now,
                    })
                }
                Err(error) => {
                    warn!(%error, "The graphics encoder did not reopen; the processor keeps streaming");
                    self.failed(now);
                    return None;
                }
            }
        }
        let trial = self.trial.as_mut()?;
        let first = trial.state.frames_submitted == 0
            && trial.state.accepts_frame(frame.width, frame.height);
        let outcome = trial.picture(frame, now);
        if first && !matches!(outcome, Ok(true)) {
            if let Some(wait) = &trial.state.amf_wait {
                // As when a stream opens: this card gets its usual settings
                // before the try counts. The time of the failure stays, so
                // they are due on the next capture.
                wait.disable();
                warn!("Trying AMF again without waiting for output");
                self.trial = None;
                self.attempts = self.attempts.saturating_sub(1);
                return None;
            }
        }
        match outcome {
            Ok(false) => None,
            Err(error) => {
                warn!(%error, "The graphics encoder did not deliver a keyframe; the processor keeps streaming");
                self.failed(now);
                None
            }
            Ok(true) => {
                self.failed = None;
                self.returned = Some(now);
                let trial = self
                    .trial
                    .take()
                    .expect("the session that delivered the picture");
                Some((Ok(trial.state), trial.reopen))
            }
        }
    }
}

impl Trial {
    fn picture(&mut self, frame: &RawFrame, now: Instant) -> Result<bool, ffmpeg_next::Error> {
        let state = &mut self.state;
        if !state.accepts_frame(frame.width, frame.height)
            || now.saturating_duration_since(self.started) > Duration::from_secs(2)
        {
            return Err(ffmpeg_next::Error::InvalidData);
        }
        state.convert(&frame.data, (frame.width * 4) as usize)?;
        let pts = state.next_pts(frame.timestamp, frame.frame_number);
        state.frame.set_pts(Some(pts));
        prepare_frame_for_encode(
            &mut state.frame,
            frame.frame_number,
            &state.opened_encoder,
            &mut 0,
            state.frames_submitted == 0,
        );
        let direct = state.opened_encoder.ends_with("_nvenc") && nvenc::on_direct3d(&state.encoder);
        let _inside = direct.then(|| nvenc::DIRECT3D.enter());
        state.send_frame(pts, frame.timestamp, frame.frame_number)?;
        match state.encoder.receive_packet(&mut state.packet) {
            Err(e) if is_eagain(&e) => Ok(false),
            Err(e) => Err(e),
            Ok(()) if state.packet.is_key() && state.packet.size() > 0 => Ok(true),
            Ok(()) => Err(ffmpeg_next::Error::InvalidData),
        }
    }
}
